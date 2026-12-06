// src/routes/frontend/editor.rs
//
// The post editor: a plain server-rendered form. No client-side state to
// desync, works without JavaScript, and the browser's own form submission
// gives the natural error-and-retry path. Datastar stays on the list page.

use crate::github::edit::{self, PostEdit};
use crate::github::{BlogContentSource, ContentError, CreatePostRequest, SavePostRequest};
use crate::routes::frontend::errors::{ContentSourceError, render_error_page};
use crate::template::TemplateRenderer;
use actix_web::{HttpResponse, web, web::Data};
use serde::Deserialize;
use std::sync::Arc;

/// The editor form. The browser sends fields, never raw frontmatter: the
/// server owns how they become file bytes, so a client cannot smuggle a
/// malformed `+++` block or drop `aliases`.
#[derive(Deserialize, Debug, Clone)]
pub struct EditorForm {
    pub title: String,
    pub date: String,
    pub description: String,
    pub categories: String,
    pub tags: String,
    /// HTML checkboxes are absent when unchecked, so this is an Option.
    pub draft: Option<String>,
    pub body: String,
    /// The blob SHA the editor was opened with — the concurrency token.
    pub sha: String,
}

/// Splits a comma-separated field into trimmed, non-empty parts, in order.
fn split_list(field: &str) -> Vec<String> {
    field
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

#[derive(Debug, PartialEq, Eq)]
pub enum FormProblem {
    TitleEmpty,
    DateInvalid,
}

impl FormProblem {
    pub(crate) fn message(&self) -> &'static str {
        match self {
            FormProblem::TitleEmpty => "A title is required.",
            FormProblem::DateInvalid => "The date must be a real calendar day written YYYY-MM-DD.",
        }
    }
}

impl EditorForm {
    /// Validates and converts to a `PostEdit`. The body is normalised to the
    /// file's own line-ending style later, by `apply_edit`'s caller.
    pub fn into_edit(&self) -> Result<PostEdit, FormProblem> {
        let title = self.title.trim();
        if title.is_empty() {
            return Err(FormProblem::TitleEmpty);
        }
        let date = self.date.trim();
        if !edit::is_valid_date(date) {
            return Err(FormProblem::DateInvalid);
        }
        Ok(PostEdit {
            title: title.to_owned(),
            date: date.to_owned(),
            description: self.description.trim().to_owned(),
            categories: split_list(&self.categories),
            tags: split_list(&self.tags),
            draft: self.draft.as_deref().is_some_and(|v| !v.is_empty()),
            body: self.body.clone(),
        })
    }

    /// The form with its lists re-joined for display, after a failed save.
    fn categories_display(&self) -> String {
        split_list(&self.categories).join(", ")
    }

    fn tags_display(&self) -> String {
        split_list(&self.tags).join(", ")
    }
}

/// Everything `edit_post.html` needs.
#[derive(serde::Serialize)]
struct EditorContext<'a> {
    title: String,
    filename: &'a str,
    sha: &'a str,
    form: EditorView,
    back_href: String,
    save_action: String,
    /// Link to the delete confirm page; empty on the create page.
    delete_href: String,
    /// Present when the save was refused: the message, and whether it was
    /// a conflict (which gets its own, more careful wording).
    error: Option<String>,
    conflict: bool,
    /// Present on the create page.
    is_new: bool,
}

#[derive(serde::Serialize)]
struct EditorView {
    title: String,
    date: String,
    description: String,
    categories: String,
    tags: String,
    draft: bool,
    body: String,
}

impl EditorView {
    fn from_edit(edit: &PostEdit) -> Self {
        Self {
            title: edit.title.clone(),
            date: edit.date.clone(),
            description: edit.description.clone(),
            categories: edit.categories.join(", "),
            tags: edit.tags.join(", "),
            draft: edit.draft,
            body: edit.body.clone(),
        }
    }

    fn from_form(form: &EditorForm) -> Self {
        Self {
            title: form.title.clone(),
            date: form.date.clone(),
            description: form.description.clone(),
            categories: form.categories_display(),
            tags: form.tags_display(),
            draft: form.draft.as_deref().is_some_and(|v| !v.is_empty()),
            body: form.body.clone(),
        }
    }
}

fn page_title(filename: &str) -> String {
    format!("Edit {filename} | Control Panel")
}

/// `GET /admin/posts/{filename}/edit` — the editor, pre-filled.
pub async fn get_edit_post(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
    path: web::Path<String>,
) -> Result<HttpResponse, actix_web::Error> {
    let filename = path.into_inner();
    if !edit::is_post_filename(&filename) {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::NOT_FOUND,
            "Post not found",
            format!("{filename} is not a post."),
        );
    }
    let entry = match content.get_post(&filename).await {
        Ok(entry) => entry,
        Err(e) => return content_error_page(&templates, &filename, e),
    };

    // The body shown is everything after the frontmatter, without the
    // separator blank line — the editor re-adds it on save.
    let Some(split) = edit::split_post(&entry.raw_markdown) else {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::UNPROCESSABLE_ENTITY,
            "Cannot edit this post",
            format!(
                "{filename} has no well-formed `+++` frontmatter block. The panel \
                 only edits posts surgically and will not rewrite a file it \
                 cannot parse; edit it by hand instead."
            ),
        );
    };
    let mut form = edit::read_edit(&split.frontmatter);
    form.body = split
        .body
        .trim_start_matches('\n')
        .trim_start_matches('\r')
        .to_owned();

    let context = EditorContext {
        title: page_title(&filename),
        filename: &filename,
        sha: &entry.sha,
        form: EditorView::from_edit(&form),
        back_href: "/admin".to_owned(),
        save_action: format!("/admin/posts/{}", url_escape(&filename)),
        delete_href: format!("/admin/posts/{}/delete", url_escape(&filename)),
        error: None,
        conflict: false,
        is_new: false,
    };
    let html = templates.render("edit_post.html", &serde_json::to_value(&context)?)?;
    Ok(HttpResponse::Ok().content_type("text/html").body(html))
}

/// `POST /admin/posts/{filename}` — validate, apply surgically, commit.
pub async fn post_edit_post(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
    path: web::Path<String>,
    web::Form(form): web::Form<EditorForm>,
) -> Result<HttpResponse, actix_web::Error> {
    let filename = path.into_inner();
    if !edit::is_post_filename(&filename) {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::NOT_FOUND,
            "Post not found",
            format!("{filename} is not a post."),
        );
    }
    let save_action = format!("/admin/posts/{}", url_escape(&filename));
    let render_back = |error: String, conflict: bool| -> Result<String, actix_web::Error> {
        let context = EditorContext {
            title: page_title(&filename),
            filename: &filename,
            sha: &form.sha,
            form: EditorView::from_form(&form),
            back_href: "/admin".to_owned(),
            save_action: save_action.clone(),
            delete_href: format!("/admin/posts/{}/delete", url_escape(&filename)),
            error: Some(error),
            conflict,
            is_new: false,
        };
        let context = serde_json::to_value(&context)?;
        Ok(templates.render("edit_post.html", &context)?)
    };

    // 1. Validate before touching the content source.
    let new_edit = match form.into_edit() {
        Ok(edit) => edit,
        Err(problem) => {
            let html = render_back(problem.message().to_owned(), false)?;
            return Ok(HttpResponse::UnprocessableEntity()
                .content_type("text/html")
                .body(html));
        }
    };

    // 2. Load the server's copy and check the concurrency token. The client
    //    never sends file bytes, so this is the only content that is edited.
    let entry = match content.get_post(&filename).await {
        Ok(entry) => entry,
        Err(e) => return content_error_page(&templates, &filename, e),
    };
    if entry.sha != form.sha {
        let html = render_back(
            format!(
                "This post changed on GitHub since you opened it (it is now at \
                 {}). Your edits were not saved. Review the current version below \
                 and re-apply your changes, or go back and reload the editor.",
                short_sha(&entry.sha)
            ),
            true,
        )?;
        return Ok(HttpResponse::Conflict()
            .content_type("text/html")
            .body(html));
    }

    // 3. Apply the edit to the server's copy and commit.
    let Some(raw) = edit::apply_edit(&entry.raw_markdown, &new_edit) else {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::UNPROCESSABLE_ENTITY,
            "Cannot edit this post",
            format!("{filename} has no well-formed `+++` frontmatter block."),
        );
    };
    let result = content
        .save_post(SavePostRequest {
            filename: filename.clone(),
            content: raw,
            sha: form.sha.clone(),
            commit_message: commit_message_for(&new_edit),
        })
        .await;

    match result {
        Ok(_) => Ok(HttpResponse::SeeOther()
            .insert_header((
                "Location",
                format!("/admin?saved={}", url_escape(&filename)),
            ))
            .finish()),
        Err(e) if e.is::<ContentError>() => {
            let conflict = matches!(
                e.downcast_ref::<ContentError>(),
                Some(ContentError::Conflict(_))
            );
            let html = render_back(conflict_message(&filename), conflict)?;
            let status = if conflict {
                actix_web::http::StatusCode::CONFLICT
            } else {
                actix_web::http::StatusCode::BAD_REQUEST
            };
            Ok(HttpResponse::build(status)
                .content_type("text/html")
                .body(html))
        }
        Err(e) => {
            tracing::error!(error = ?e, %filename, "failed to save post");
            Err(ContentSourceError::from_templates(&templates).into())
        }
    }
}

/// The form for a new post. Same fields as the editor, minus the SHA: there
/// is no file yet to be concurrent with. Text fields default when absent so
/// a trimmed-down form is not a 400.
#[derive(Deserialize, Debug, Clone)]
pub struct NewPostForm {
    pub title: String,
    #[serde(default)]
    pub date: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub categories: String,
    #[serde(default)]
    pub tags: String,
    pub draft: Option<String>,
    #[serde(default)]
    pub body: String,
}

impl NewPostForm {
    fn to_editor_form(&self) -> EditorForm {
        EditorForm {
            title: self.title.clone(),
            date: self.date.clone(),
            description: self.description.clone(),
            categories: self.categories.clone(),
            tags: self.tags.clone(),
            draft: self.draft.clone(),
            body: self.body.clone(),
            sha: String::new(),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum NewPostProblem {
    Form(FormProblem),
    /// The title has no letters or digits, so there is no filename to make.
    TitleHasNoSlug,
    /// A post with this filename already exists.
    AlreadyExists(String),
}

impl NewPostProblem {
    fn message(&self) -> String {
        match self {
            NewPostProblem::Form(problem) => problem.message().to_owned(),
            NewPostProblem::TitleHasNoSlug => {
                "The title needs at least one letter or number, so a filename can be made \
                 from it."
                    .to_owned()
            }
            NewPostProblem::AlreadyExists(filename) => {
                format!("A post named {filename} already exists. Choose a different title or date.")
            }
        }
    }
}

/// `GET /admin/posts/new` — a blank editor. A new post starts as a draft
/// dated today: publishing it is a deliberate act.
pub async fn get_new_post(
    templates: Data<dyn TemplateRenderer>,
) -> Result<HttpResponse, actix_web::Error> {
    let today = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .map(|s| s[..10].to_owned())
        .unwrap_or_default();
    let context = EditorContext {
        title: "New post | Control Panel".to_owned(),
        filename: "the filename comes from the title and date",
        sha: "",
        form: EditorView {
            title: String::new(),
            date: today,
            description: String::new(),
            categories: String::new(),
            tags: String::new(),
            draft: true,
            body: String::new(),
        },
        back_href: "/admin".to_owned(),
        save_action: "/admin/posts".to_owned(),
        delete_href: String::new(),
        error: None,
        conflict: false,
        is_new: true,
    };
    let html = templates.render("edit_post.html", &serde_json::to_value(&context)?)?;
    Ok(HttpResponse::Ok().content_type("text/html").body(html))
}

/// `POST /admin/posts` — validate, scaffold, commit. Lands on the new
/// post's editor, so the next step (writing it) is one page away.
pub async fn post_new_post(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
    web::Form(form): web::Form<NewPostForm>,
) -> Result<HttpResponse, actix_web::Error> {
    let render_back = |problem: Option<&NewPostProblem>| -> Result<String, actix_web::Error> {
        let context = EditorContext {
            title: "New post | Control Panel".to_owned(),
            filename: "the filename comes from the title and date",
            sha: "",
            form: EditorView::from_form(&form.to_editor_form()),
            back_href: "/admin".to_owned(),
            save_action: "/admin/posts".to_owned(),
            delete_href: String::new(),
            error: problem.map(NewPostProblem::message),
            conflict: matches!(problem, Some(NewPostProblem::AlreadyExists(_))),
            is_new: true,
        };
        let context = serde_json::to_value(&context)?;
        Ok(templates.render("edit_post.html", &context)?)
    };

    // 1. Validate before touching the content source. The title is judged
    //    fully first: a title with no letters or digits has no filename,
    //    and that is the thing the user can fix.
    let title = form.title.trim();
    if title.is_empty() {
        let html = render_back(Some(&NewPostProblem::Form(FormProblem::TitleEmpty)))?;
        return Ok(HttpResponse::UnprocessableEntity()
            .content_type("text/html")
            .body(html));
    }
    let filename = edit::post_filename(form.date.trim(), title);
    if !edit::is_post_filename(&filename) {
        let problem = if edit::slugify(title).is_empty() {
            NewPostProblem::TitleHasNoSlug
        } else {
            NewPostProblem::Form(FormProblem::DateInvalid)
        };
        let html = render_back(Some(&problem))?;
        return Ok(HttpResponse::UnprocessableEntity()
            .content_type("text/html")
            .body(html));
    }
    let new_edit = match form.to_editor_form().into_edit() {
        Ok(edit) => edit,
        Err(problem) => {
            let html = render_back(Some(&NewPostProblem::Form(problem)))?;
            return Ok(HttpResponse::UnprocessableEntity()
                .content_type("text/html")
                .body(html));
        }
    };
    let Some(raw) = edit::scaffold_post(&new_edit) else {
        let html = render_back(Some(&NewPostProblem::Form(FormProblem::DateInvalid)))?;
        return Ok(HttpResponse::UnprocessableEntity()
            .content_type("text/html")
            .body(html));
    };

    // 2. Commit. The source refuses a taken filename, so a race between
    //    the check and the write cannot overwrite anything.
    let result = content
        .create_post(CreatePostRequest {
            filename: filename.clone(),
            content: raw,
            commit_message: format!("New post: {}", new_edit.title),
        })
        .await;
    match result {
        Ok(_) => Ok(HttpResponse::SeeOther()
            .insert_header((
                "Location",
                format!("/admin/posts/{}/edit?created=1", url_escape(&filename)),
            ))
            .finish()),
        Err(e) if e.is::<ContentError>() => {
            let (problem, status) = match e.downcast_ref::<ContentError>() {
                Some(ContentError::AlreadyExists(name)) => (
                    NewPostProblem::AlreadyExists(name.clone()),
                    actix_web::http::StatusCode::CONFLICT,
                ),
                _ => {
                    // Read-only source, or the like: the editor's own page
                    // explains it.
                    return content_error_page(&templates, &filename, e);
                }
            };
            let html = render_back(Some(&problem))?;
            Ok(HttpResponse::build(status)
                .content_type("text/html")
                .body(html))
        }
        Err(e) => {
            tracing::error!(error = ?e, %filename, "failed to create post");
            Err(ContentSourceError::from_templates(&templates).into())
        }
    }
}

/// `POST /admin/posts/{filename}/draft` — flip the draft flag in place.
///
/// The table's one-button form. Same guard as a save: the SHA the row was
/// rendered with must still be current, so a toggle cannot clobber an edit
/// made in between. Redirects back to the list on success.
pub async fn post_toggle_draft(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
    path: web::Path<String>,
    web::Form(form): web::Form<DraftToggleForm>,
) -> Result<HttpResponse, actix_web::Error> {
    let filename = path.into_inner();
    if !edit::is_post_filename(&filename) {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::NOT_FOUND,
            "Post not found",
            format!("{filename} is not a post."),
        );
    }
    let entry = match content.get_post(&filename).await {
        Ok(entry) => entry,
        Err(e) => return content_error_page(&templates, &filename, e),
    };
    if entry.sha != form.sha {
        return toggle_conflict_page(&templates, &filename);
    }
    let Some(raw) = edit::toggle_draft(&entry.raw_markdown) else {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::UNPROCESSABLE_ENTITY,
            "Cannot change this post",
            format!("{filename} has no well-formed `+++` frontmatter block."),
        );
    };
    let was_draft = entry.summary.draft;
    let commit_message = if was_draft {
        format!(
            "Publish post: {}",
            entry.summary.title.clone().unwrap_or_default()
        )
    } else {
        format!(
            "Unpublish post: {}",
            entry.summary.title.clone().unwrap_or_default()
        )
    };
    let result = content
        .save_post(SavePostRequest {
            filename: filename.clone(),
            content: raw,
            sha: form.sha.clone(),
            commit_message,
        })
        .await;
    match result {
        Ok(_) => Ok(HttpResponse::SeeOther()
            .insert_header((
                "Location",
                format!(
                    "/admin?{}",
                    if was_draft {
                        "published=1"
                    } else {
                        "unpublished=1"
                    }
                ),
            ))
            .finish()),
        Err(e) if e.is::<ContentError>() => {
            // The most likely cause is a 409 from GitHub: the post changed
            // between the read and the write. Say so rather than redirect
            // as if it had worked.
            toggle_conflict_page(&templates, &filename)
        }
        Err(e) => {
            tracing::error!(error = ?e, %filename, "failed to toggle draft");
            Err(ContentSourceError::from_templates(&templates).into())
        }
    }
}

/// The form the toggle button and the delete page submit: just the
/// concurrency token.
#[derive(Deserialize, Debug, Clone)]
pub struct DraftToggleForm {
    pub sha: String,
}

/// `GET /admin/posts/{filename}/delete` — the confirm page. A GET never
/// deletes; it shows exactly what will go and carries the SHA the user is
/// looking at, so a change after this point is caught.
pub async fn get_delete_post(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
    path: web::Path<String>,
) -> Result<HttpResponse, actix_web::Error> {
    let filename = path.into_inner();
    if !edit::is_post_filename(&filename) {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::NOT_FOUND,
            "Post not found",
            format!("{filename} is not a post."),
        );
    }
    let entry = match content.get_post(&filename).await {
        Ok(entry) => entry,
        Err(e) => return content_error_page(&templates, &filename, e),
    };
    let context = serde_json::json!({
        "filename": filename,
        "sha": entry.sha,
        "post": {
            "title": entry.summary.title.clone().unwrap_or_else(|| filename.clone()),
            "draft": entry.summary.draft,
        },
        "delete_action": format!("/admin/posts/{}/delete", url_escape(&filename)),
        "cancel_href": format!("/admin/posts/{}/edit", url_escape(&filename)),
    });
    let html = templates.render("delete_post.html", &context)?;
    Ok(HttpResponse::Ok().content_type("text/html").body(html))
}

/// `POST /admin/posts/{filename}/delete` — the act, guarded by the SHA the
/// confirm page showed.
pub async fn post_delete_post(
    templates: Data<dyn TemplateRenderer>,
    content: Data<Arc<dyn BlogContentSource>>,
    path: web::Path<String>,
    web::Form(form): web::Form<DraftToggleForm>,
) -> Result<HttpResponse, actix_web::Error> {
    let filename = path.into_inner();
    if !edit::is_post_filename(&filename) {
        return render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::NOT_FOUND,
            "Post not found",
            format!("{filename} is not a post."),
        );
    }
    // Check the token before deleting: the content source enforces it too,
    // but checking first means a stale confirm never reaches a destructive
    // call, and gives the clearer message.
    match content.get_post(&filename).await {
        Ok(entry) if entry.sha != form.sha => {
            return render_error_page(
                templates.as_ref(),
                actix_web::http::StatusCode::CONFLICT,
                "This post changed since you opened the delete page",
                format!(
                    "{filename} was edited after you asked to delete it, so nothing \
                     was deleted — you may not have seen its latest version. Open it \
                     to review, then delete again if you still want to."
                ),
            );
        }
        Ok(_) => {}
        Err(e) => return content_error_page(&templates, &filename, e),
    }
    match content.delete_post(&filename, &form.sha).await {
        Ok(()) => Ok(HttpResponse::SeeOther()
            .insert_header(("Location", "/admin?deleted=1"))
            .finish()),
        Err(e) if e.is::<ContentError>() => {
            // A 409 from GitHub: changed between the check and the delete.
            render_error_page(
                templates.as_ref(),
                actix_web::http::StatusCode::CONFLICT,
                "This post changed since you opened the delete page",
                format!("{filename} changed, so nothing was deleted. Reload and try again."),
            )
        }
        Err(e) => {
            tracing::error!(error = ?e, %filename, "failed to delete post");
            Err(ContentSourceError::from_templates(&templates).into())
        }
    }
}

/// A toggle whose row was out of date. There is no typed text to keep, so
/// the page just explains and points back at the list, which is current.
fn toggle_conflict_page(
    templates: &Data<dyn TemplateRenderer>,
    filename: &str,
) -> Result<HttpResponse, actix_web::Error> {
    render_error_page(
        templates.as_ref(),
        actix_web::http::StatusCode::CONFLICT,
        "That row was out of date",
        format!(
            "{filename} changed since the list was loaded, so its status was \
             not changed. Reload the posts list and try again."
        ),
    )
}

fn conflict_message(filename: &str) -> String {
    format!(
        "GitHub refused the save because {filename} changed after this editor \
         was opened. Your edits were not saved. Reload the editor to see the \
         current version, then re-apply your changes."
    )
}

fn short_sha(sha: &str) -> &str {
    &sha[..sha.len().min(7)]
}

/// The commit message: names what changed, so `git log` reads usefully.
fn commit_message_for(edit: &PostEdit) -> String {
    format!("Edit post: {}", edit.title)
}

/// Percent-encodes a filename for use in a URL path or query value.
pub(crate) fn url_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Maps a content error to its themed page: a missing post is a 404, a
/// read-only source says so, anything else is the posts-unavailable page.
fn content_error_page(
    templates: &Data<dyn TemplateRenderer>,
    filename: &str,
    error: anyhow::Error,
) -> Result<HttpResponse, actix_web::Error> {
    match error.downcast_ref::<ContentError>() {
        Some(ContentError::NotFound(_)) => render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::NOT_FOUND,
            "Post not found",
            format!("There is no post named {filename}."),
        ),
        Some(ContentError::ReadOnly) => render_error_page(
            templates.as_ref(),
            actix_web::http::StatusCode::FORBIDDEN,
            "Editing is not available",
            "The content source is read-only, so posts cannot be saved from here.",
        ),
        _ => {
            tracing::error!(error = ?error, %filename, "failed to load post");
            Err(
                crate::routes::frontend::errors::ContentSourceError::from_templates(templates)
                    .into(),
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn form(sha: &str) -> EditorForm {
        EditorForm {
            title: "A Title".into(),
            date: "2026-12-07".into(),
            description: "Desc".into(),
            categories: "Rust, Web".into(),
            tags: "a, b ,,".into(),
            draft: Some("on".into()),
            body: "Body.\n".into(),
            sha: sha.into(),
        }
    }

    #[test]
    fn a_valid_form_becomes_an_edit() {
        let edit = form("abc").into_edit().unwrap();
        assert_eq!(edit.title, "A Title");
        assert_eq!(edit.date, "2026-12-07");
        assert_eq!(edit.categories, vec!["Rust", "Web"]);
        assert_eq!(edit.tags, vec!["a", "b"], "empty parts dropped");
        assert!(edit.draft);
    }

    #[test]
    fn an_unchecked_draft_box_means_not_draft() {
        let edit = EditorForm {
            draft: None,
            ..form("abc")
        }
        .into_edit()
        .unwrap();
        assert!(!edit.draft);
    }

    #[test]
    fn an_empty_title_is_refused() {
        let bad = EditorForm {
            title: "   ".into(),
            ..form("abc")
        };
        assert_eq!(bad.into_edit(), Err(FormProblem::TitleEmpty));
    }

    #[test]
    fn an_impossible_date_is_refused() {
        let bad = EditorForm {
            date: "2026-02-30".into(),
            ..form("abc")
        };
        assert_eq!(bad.into_edit(), Err(FormProblem::DateInvalid));
    }

    #[test]
    fn filenames_are_percent_encoded_for_urls() {
        assert_eq!(url_escape("2026-01-01-hello.md"), "2026-01-01-hello.md");
        assert_eq!(url_escape("a b.md"), "a%20b.md");
        assert_eq!(url_escape("x?y&z"), "x%3Fy%26z");
    }

    #[test]
    fn commit_messages_name_the_post() {
        let edit = form("abc").into_edit().unwrap();
        assert_eq!(commit_message_for(&edit), "Edit post: A Title");
    }
}
