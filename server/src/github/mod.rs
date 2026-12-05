// src/github/mod.rs

use anyhow::Context;
use serde::Deserialize;
use std::collections::BTreeSet;
use std::future::Future;
use std::pin::Pin;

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

/// One row of the posts table.
#[derive(Debug, Clone)]
pub struct PostSummary {
    /// File name in `content/blog/`, e.g. `2026-04-06-rust-setting-up.md`.
    pub filename: String,
    /// Derived from the filename: date prefix if present, else `None`.
    pub date: Option<String>,
    pub title: Option<String>,
    pub description: Option<String>,
    pub categories: BTreeSet<String>,
    pub tags: BTreeSet<String>,
    pub draft: bool,
    /// Present when the file could not be parsed; the row renders an
    /// error badge instead of fields.
    pub error: Option<String>,
    pub size_bytes: u64,
}

/// A fully-parsed post plus its GitHub blob sha — the optimistic
/// concurrency token the write path (Phase 2) will send back.
#[derive(Debug, Clone)]
pub struct PostEntry {
    pub summary: PostSummary,
    pub sha: String,
    pub raw_markdown: String,
}

/// Content source for the panel. A trait so tests can inject canned
/// listings without touching GitHub.
pub trait BlogContentSource: Send + Sync {
    /// List every post in `content/blog/`, sorted newest first.
    fn list_posts(
        &self,
    ) -> Pin<Box<dyn Future<Output = anyhow::Result<Vec<PostEntry>>> + Send + '_>>;
}

/// GitHub-backed content source: reads `content/blog/*.md` from the
/// repository through the GitHub Contents API.
pub struct GithubService {
    inner: octocrab::Octocrab,
    owner: String,
    repo: String,
    branch: String,
}

impl GithubService {
    pub fn new(
        api_base_url: Option<String>,
        token: Option<String>,
        owner: String,
        repo: String,
        branch: String,
    ) -> anyhow::Result<Self> {
        let mut builder = octocrab::Octocrab::builder();
        if let Some(base) = api_base_url {
            builder = builder.base_uri(base)?;
        }
        match token {
            Some(token) if !token.trim().is_empty() => {
                builder = builder.personal_token(token);
            }
            _ => {
                // Unauthenticated: enough for a public repo, heavily
                // rate-limited. A production deployment sets the token.
                tracing::warn!("no GitHub token configured; using unauthenticated API access");
            }
        }
        let inner = builder
            .build()
            .context("failed to build the GitHub client")?;
        Ok(Self {
            inner,
            owner,
            repo,
            branch,
        })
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
            use base64::Engine as _;

            // One Contents-API call for the directory: each item carries
            // name, sha, size, and (for small files) base64-encoded content.
            let listing = self
                .inner
                .repos(&self.owner, &self.repo)
                .get_content()
                .path("content/blog")
                .r#ref(&self.branch)
                .send()
                .await
                .context("GitHub refused the content listing")?;

            let mut entries = Vec::new();
            for item in listing.items {
                if !item.name.ends_with(".md") {
                    continue;
                }

                let decoded = item
                    .content
                    .as_deref()
                    .map(|encoded| {
                        base64::engine::general_purpose::STANDARD
                            .decode(encoded.replace('\n', ""))
                            .ok()
                            .and_then(|bytes| String::from_utf8(bytes).ok())
                    })
                    .unwrap_or(None);

                let summary = match &decoded {
                    Some(raw) => parse_post_summary(&item.name, item.size.max(0) as u64, raw),
                    None => {
                        // Contents API omits content for files >= 1 MiB and
                        // on some edge responses; fetch that file directly.
                        match self
                            .inner
                            .repos(&self.owner, &self.repo)
                            .get_content()
                            .path(format!("content/blog/{}", item.name))
                            .r#ref(&self.branch)
                            .send()
                            .await
                        {
                            Ok(contents) => {
                                let raw = contents
                                    .items
                                    .first()
                                    .and_then(|c| c.content.as_deref())
                                    .and_then(|encoded| {
                                        base64::engine::general_purpose::STANDARD
                                            .decode(encoded.replace('\n', ""))
                                            .ok()
                                    })
                                    .and_then(|bytes| String::from_utf8(bytes).ok());
                                match raw {
                                    Some(raw) => parse_post_summary(
                                        &item.name,
                                        item.size.max(0) as u64,
                                        &raw,
                                    ),
                                    None => error_row(
                                        &item.name,
                                        &item.sha,
                                        item.size.max(0) as u64,
                                        "could not fetch file content from GitHub",
                                    ),
                                }
                            }
                            Err(e) => {
                                tracing::warn!(file = %item.name, error = %e, "failed to fetch post content");
                                error_row(
                                    &item.name,
                                    &item.sha,
                                    item.size.max(0) as u64,
                                    "could not fetch file content from GitHub",
                                )
                            }
                        }
                    }
                };

                entries.push(PostEntry {
                    summary,
                    sha: item.sha,
                    raw_markdown: decoded.unwrap_or_default(),
                });
            }

            entries.sort_by(|a, b| b.summary.filename.cmp(&a.summary.filename));
            Ok(entries)
        })
    }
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
