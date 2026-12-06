// src/routes/frontend/admin.rs

use crate::github::{BlogContentSource, PostEntry, PostSummary};
use crate::routes::frontend::errors::content_source_error;
use crate::template::TemplateRenderer;
use actix_sse::{Event, Sse};
use actix_web::body::InfallibleStream;
use actix_web::{HttpResponse, web::Data};
use asynk_strim::{Yielder, stream_fn};
use datastar::prelude::{ElementPatchMode, PatchElements};
use futures_core::Stream;
use serde::Serialize;
use std::pin::Pin;
use std::sync::Arc;

#[derive(Serialize)]
struct AdminContext {
    title: &'static str,
    post_count: usize,
    draft_count: usize,
    posts: Vec<PostRow>,
}

#[derive(Serialize)]
struct PostRow {
    title: String,
    date: String,
    description: String,
    tags: String,
    draft: bool,
    size: String,
    error: String,
}

impl From<&PostEntry> for PostRow {
    fn from(entry: &PostEntry) -> Self {
        Self::from_summary(&entry.summary)
    }
}

impl PostRow {
    fn from_summary(summary: &PostSummary) -> Self {
        Self {
            title: summary
                .title
                .clone()
                .unwrap_or_else(|| summary.filename.clone()),
            date: summary.date.clone().unwrap_or_default(),
            description: summary.description.clone().unwrap_or_default(),
            tags: {
                let mut parts: Vec<String> = summary.categories.iter().cloned().collect();
                parts.extend(summary.tags.iter().cloned());
                parts.join(", ")
            },
            draft: summary.draft,
            size: format_bytes(summary.size_bytes),
            error: summary.error.clone().unwrap_or_default(),
        }
    }
}

fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KiB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MiB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// `GET /admin` — the control panel home: the posts table.
pub async fn get_admin_page(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
) -> Result<HttpResponse, actix_web::Error> {
    let entries = match content.list_posts().await {
        Ok(entries) => entries,
        Err(e) => {
            tracing::error!(error = ?e, "failed to list posts");
            return content_source_error(&templates);
        }
    };

    let mut rows: Vec<PostRow> = entries.iter().map(PostRow::from).collect();
    rows.sort_by(|a, b| b.date.cmp(&a.date));
    let draft_count = rows.iter().filter(|r| r.draft).count();

    let context = AdminContext {
        title: "Posts",
        post_count: rows.len(),
        draft_count,
        posts: rows,
    };

    let html = templates.render("admin.html", &serde_json::to_value(&context)?)?;
    Ok(HttpResponse::Ok().content_type("text/html").body(html))
}

/// `GET /admin/fragments/posts` — the posts table, as a Datastar response.
///
/// Datastar's `@get` action consumes a Server-Sent Events stream of
/// `datastar-patch-elements` events, not a bare HTML body. This streams a
/// single event that replaces the inner content of `#posts-table` with the
/// rendered table. Lives inside the guarded `/admin` scope, so the session
/// is already verified by `RequireAdmin`.
pub async fn get_posts_fragment(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
) -> Result<
    actix_web::Either<
        Sse<InfallibleStream<Pin<Box<dyn Stream<Item = Event> + Send>>>>,
        HttpResponse,
    >,
    actix_web::Error,
> {
    let entries = match content.list_posts().await {
        Ok(entries) => entries,
        Err(e) => {
            tracing::error!(error = ?e, "failed to list posts for fragment");
            return Ok(actix_web::Either::Right(content_source_error(&templates)?));
        }
    };

    let mut rows: Vec<PostRow> = entries.iter().map(PostRow::from).collect();
    rows.sort_by(|a, b| b.date.cmp(&a.date));
    let draft_count = rows.iter().filter(|r| r.draft).count();

    let context = serde_json::json!({
        "post_count": rows.len(),
        "draft_count": draft_count,
        "posts": rows,
    });
    let html = templates.render("fragments/posts_table.html", &context)?;

    let patch = PatchElements::new(html)
        .selector("#posts-table")
        .mode(ElementPatchMode::Inner);
    let event: Event = patch.into();

    let stream = stream_fn(move |mut yielder: Yielder<Event>| async move {
        yielder.yield_item(event).await;
    });
    let boxed: Pin<Box<dyn Stream<Item = Event> + Send>> = Box::pin(stream);
    Ok(actix_web::Either::Left(Sse::from_infallible_stream(boxed)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_bytes_reads_like_a_human() {
        assert_eq!(format_bytes(64), "64 B");
        assert_eq!(format_bytes(2048), "2.0 KiB");
        assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
    }
}
