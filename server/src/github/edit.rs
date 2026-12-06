// src/github/edit.rs
//
// Surgical frontmatter and body edits for taxus posts.
//
// Posts carry fields the panel does not model — `aliases` on most of them,
// `summary` on a few, an unquoted TOML `date` on nearly all. Parsing the
// frontmatter into a struct and re-serialising it would silently delete
// every unmodelled key on each save. So the panel never re-serialises: it
// edits the lines it owns and leaves every other byte of the file alone.
//
// A file is three regions: the `+++` fence, the frontmatter lines, and the
// body. Each owned field is one `key = value` line — replaced in place when
// present, inserted at a canonical position when missing. The body is
// replaced only when it actually changed.

/// The frontmatter fields the editor owns. Anything not listed here is
/// preserved verbatim.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostEdit {
    pub title: String,
    /// `YYYY-MM-DD`, written as an unquoted TOML date to match taxus.
    pub date: String,
    pub description: String,
    /// Order is preserved as written; a no-op edit must not re-sort.
    pub categories: Vec<String>,
    pub tags: Vec<String>,
    pub draft: bool,
    /// The markdown below the frontmatter. Compared byte-for-byte with the
    /// existing body; written only when different, so line endings and the
    /// trailing newline of an untouched body survive.
    pub body: String,
}

/// The frontmatter keys the editor owns, in canonical order. A missing key
/// is inserted before the first recognised key that ranks after it, or
/// appended to the frontmatter if none does.
const OWNED_KEYS: [&str; 6] = [
    "title",
    "date",
    "description",
    "categories",
    "tags",
    "draft",
];

/// Canonical rank of a key the editor recognises. `summary` is not owned
/// but is an ordering anchor: it sits between `description` and
/// `categories` in real posts, so a file that has it but lacks, say,
/// `description` should get `description` inserted *before* `summary`,
/// not after `draft`.
fn key_rank(key: &str) -> Option<usize> {
    const ALL: [&str; 7] = [
        "title",
        "date",
        "description",
        "summary",
        "categories",
        "tags",
        "draft",
    ];
    ALL.iter().position(|k| *k == key)
}

/// A parsed file, split into its regions. `frontmatter` holds the lines
/// between the fences, without them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SplitPost<'a> {
    pub frontmatter: Vec<&'a str>,
    pub body: &'a str,
    /// The newline sequence the file uses, so inserted lines match.
    pub newline: &'a str,
}

/// Splits a post into frontmatter lines and body. Returns `None` when the
/// file does not open with a `+++` fence — such a file cannot be edited
/// surgically and must not be re-serialised, so the editor refuses it.
pub fn split_post(raw: &str) -> Option<SplitPost<'_>> {
    // The file's newline is whatever terminates its opening fence. Detecting
    // it there rather than file-wide keeps a mixed file parseable: a body
    // saved with the other ending must not stop the frontmatter reading.
    let newline = if raw.starts_with("+++\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut lines = raw.split(newline);

    // The fence must be the very first line; leading blank lines are not
    // tolerated, matching how taxus reads frontmatter.
    if lines.next()? != "+++" {
        return None;
    }

    let mut frontmatter = Vec::new();
    let mut rest = Vec::new();
    let mut closed = false;
    for line in lines {
        if !closed {
            if line == "+++" {
                closed = true;
                continue;
            }
            frontmatter.push(line);
        } else {
            rest.push(line);
        }
    }
    if !closed {
        return None;
    }

    // `rest` is the body lines plus the (possibly empty) tail after the
    // final newline. Rejoin them to get the body exactly as it was.
    let body = rest.join(newline);
    Some(SplitPost {
        frontmatter,
        body: &raw[raw.len() - body.len()..],
        newline,
    })
}

/// The key of a frontmatter line, if it is a `key = value` pair. Handles
/// whitespace around the `=` and quoted keys are not used by taxus.
fn line_key(line: &str) -> Option<&str> {
    let (key, _) = line.split_once('=')?;
    let key = key.trim();
    // A line that starts with `#` is a comment, not a key.
    if key.is_empty() || key.starts_with('#') || key.contains(' ') {
        return None;
    }
    Some(key)
}

/// Renders one owned field as a TOML line, in taxus's own style: strings
/// quoted with basic escapes, lists inline, dates bare, booleans plain.
fn render_line(key: &str, edit: &PostEdit) -> String {
    match key {
        "title" => format!("title = {}", toml_string(&edit.title)),
        "date" => format!("date = {}", edit.date),
        "description" => format!("description = {}", toml_string(&edit.description)),
        "categories" => format!(
            "categories = {}",
            toml_list(edit.categories.iter().map(String::as_str))
        ),
        "tags" => format!("tags = {}", toml_list(edit.tags.iter().map(String::as_str))),
        "draft" => format!("draft = {}", edit.draft),
        _ => unreachable!("only called with a key from OWNED_KEYS"),
    }
}

/// A TOML basic string. Escapes the characters TOML requires; everything
/// else, including non-ASCII, passes through unchanged.
fn toml_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// An inline TOML array of strings.
fn toml_list<'a>(items: impl Iterator<Item = &'a str>) -> String {
    let parts: Vec<String> = items.map(toml_string).collect();
    format!("[{}]", parts.join(", "))
}

/// Parses an inline TOML array of strings, tolerating the spacing real
/// posts use. Returns `None` for anything it does not understand, which
/// the caller treats as "leave this line alone".
fn parse_toml_list(value: &str) -> Option<Vec<String>> {
    // A bare `[..]` at the top of a TOML document is a table header, not
    // an array; an inline array only means an array as a value. So parse
    // it as one.
    #[derive(serde::Deserialize)]
    struct List {
        v: Vec<String>,
    }
    toml::from_str::<List>(&format!("v = {value}"))
        .ok()
        .map(|l| l.v)
}

/// Parses a TOML string value. A bare value is not a TOML document, so it
/// is parsed as one field.
fn parse_toml_string(value: &str) -> Option<String> {
    #[derive(serde::Deserialize)]
    struct Value {
        v: String,
    }
    toml::from_str::<Value>(&format!("v = {value}"))
        .ok()
        .map(|v| v.v)
}

/// Reads the owned fields out of a frontmatter block, for pre-filling the
/// editor. Keys that are missing or unparseable yield their default.
pub fn read_edit(frontmatter: &[&str]) -> PostEdit {
    let mut edit = PostEdit::default();
    for line in frontmatter {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        match key {
            "title" => edit.title = parse_toml_string(value).unwrap_or_default(),
            "date" => edit.date = value.trim_matches('"').to_owned(),
            "description" => edit.description = parse_toml_string(value).unwrap_or_default(),
            "categories" => {
                if let Some(v) = parse_toml_list(value) {
                    edit.categories = v;
                }
            }
            "tags" => {
                if let Some(v) = parse_toml_list(value) {
                    edit.tags = v;
                }
            }
            "draft" => edit.draft = value == "true",
            _ => {}
        }
    }
    edit
}

/// Whether `line`, an owned frontmatter line, already expresses the value
/// in `edit`. Compared on parsed value rather than text, so `draft = false`
/// and `draft = false ` are both "unchanged" for a `false` edit.
fn field_is_unchanged(key: &str, line: &str, edit: &PostEdit) -> bool {
    let value = line.split_once('=').map(|(_, v)| v.trim()).unwrap_or("");
    match key {
        "title" => parse_toml_string(value).is_some_and(|v| v == edit.title),
        "date" => value.trim_matches('"') == edit.date,
        "description" => parse_toml_string(value).is_some_and(|v| v == edit.description),
        "categories" => parse_toml_list(value).is_some_and(|v| v == edit.categories),
        "tags" => parse_toml_list(value).is_some_and(|v| v == edit.tags),
        "draft" => value == edit.draft.to_string(),
        _ => false,
    }
}

/// Whether an owned key's value in `edit` is worth a line. Empty strings,
/// empty lists, and `false` booleans are the defaults a missing line
/// already implies, so inserting them would only add noise.
fn line_is_meaningful(key: &str, edit: &PostEdit) -> bool {
    match key {
        "title" => !edit.title.trim().is_empty(),
        "date" => !edit.date.trim().is_empty(),
        "description" => !edit.description.trim().is_empty(),
        "categories" => !edit.categories.is_empty(),
        "tags" => !edit.tags.is_empty(),
        // `draft` is special: `false` is meaningful because taxus treats a
        // missing `draft` as not-draft too, so writing it is harmless and
        // it makes the state explicit — but a missing `draft` left as
        // `false` is still a no-op, so we do NOT insert it.
        "draft" => edit.draft,
        _ => false,
    }
}

/// Applies `edit` to `raw`, touching only the lines it owns.
///
/// Owned keys present in the file are rewritten in place; missing ones are
/// inserted at their canonical position. Lines the panel does not own are
/// carried over byte-for-byte, in their original order. The body is
/// replaced only when it differs from the existing body.
pub fn apply_edit(raw: &str, edit: &PostEdit) -> Option<String> {
    let split = split_post(raw)?;
    let nl = split.newline;

    // For each frontmatter line: `(is the key owned, its canonical rank)`.
    // Anchor keys rank but are not rewritten; unknown lines do neither.
    let keyed: Vec<(bool, Option<usize>)> = split
        .frontmatter
        .iter()
        .map(|line| {
            let key = line_key(line);
            (
                key.is_some_and(|k| OWNED_KEYS.contains(&k)),
                key.and_then(key_rank),
            )
        })
        .collect();

    // Owned keys the file does not carry yet, by rank. A missing key is
    // only inserted when the edit gives it something to say: a post that
    // never had a `description` line and is saved with an empty description
    // stays as it was, rather than gaining `description = ""`.
    let missing: Vec<(usize, &str)> = OWNED_KEYS
        .iter()
        .filter_map(|k| key_rank(k).map(|r| (r, *k)))
        .filter(|(r, _)| !keyed.iter().any(|(_, rank)| *rank == Some(*r)))
        .filter(|(_, k)| line_is_meaningful(k, edit))
        .collect();

    // Rewrite owned lines in place, carry everything else untouched, and
    // insert each missing key immediately before the first recognised key
    // (owned or anchor) that ranks after it. Unrecognised lines never
    // influence where a missing key lands.
    let mut out: Vec<String> = Vec::with_capacity(split.frontmatter.len() + missing.len());
    let mut next_missing = 0usize;
    for (line, (owned, rank)) in split.frontmatter.iter().zip(&keyed) {
        if let Some(r) = rank {
            while let Some((m, key)) = missing.get(next_missing) {
                if *m < *r {
                    out.push(render_line(key, edit));
                    next_missing += 1;
                } else {
                    break;
                }
            }
        }
        if *owned {
            let key = line_key(line).unwrap();
            // Carry the original line through verbatim when the edit leaves
            // this field unchanged. Only a field whose value actually
            // differs is re-rendered, so quirks in the file — a trailing
            // space, a different but equivalent quoting — survive a save
            // that did not touch them.
            out.push(if field_is_unchanged(key, line, edit) {
                (*line).to_owned()
            } else {
                render_line(key, edit)
            });
        } else {
            out.push((*line).to_owned());
        }
    }
    // Anything still missing ranks after every recognised key: append it.
    for (_, key) in &missing[next_missing..] {
        out.push(render_line(key, edit));
    }

    // The body: everything after the closing fence's own newline, exactly
    // as it was — including the separator blank line, or its absence.
    //
    // `split.body` is the raw tail of the file after that newline ("", or
    // "\nB.", or "B."). Re-emitting the fence's newline followed by the
    // tail reproduces the file byte-for-byte. Only a *changed* body is
    // normalised to taxus's one-blank-line separator.
    let tail = if edit.body.is_empty() || edit.body == split.body {
        split.body.to_owned()
    } else {
        // The editor sends the bare body; give it the standard separator.
        // Browsers submit <textarea> values with CRLF line endings
        // regardless of the file's, so normalise to the file's own style —
        // otherwise every save through the panel would flip an LF post to
        // mixed endings.
        let body = normalise_newlines(&edit.body, nl);
        let body = body.trim_start_matches(nl);
        format!("{nl}{body}")
    };

    let mut result = String::with_capacity(raw.len() + tail.len());
    result.push_str("+++");
    result.push_str(nl);
    result.push_str(&out.join(nl));
    result.push_str(nl);
    result.push_str("+++");
    result.push_str(nl);
    result.push_str(&tail);
    Some(result)
}

/// Flips a post's `draft` flag, touching nothing else. A post with no
/// `draft` line is published, so the first toggle inserts `draft = true` at
/// the canonical position; toggling back writes `draft = false` rather than
/// removing the line, which is explicit and matches what the editor writes.
///
/// Returns `None` for a file without well-formed frontmatter.
pub fn toggle_draft(raw: &str) -> Option<String> {
    let split = split_post(raw)?;
    let mut edit = read_edit(&split.frontmatter);
    edit.draft = !edit.draft;
    edit.body = split.body.to_owned();
    apply_edit(raw, &edit)
}

/// Builds the file for a new post from its fields. LF line endings
/// throughout, as befits a fresh file. Only fields with something to say get
/// a line — the same rule `apply_edit` uses for inserting a missing key —
/// so a lean post never starts life with `description = ""`.
///
/// Returns `None` when the edit could not make a valid post: no title, or a
/// date that is not a real calendar day.
pub fn scaffold_post(edit: &PostEdit) -> Option<String> {
    if edit.title.trim().is_empty() || !is_valid_date(edit.date.trim()) {
        return None;
    }
    let mut result = String::new();
    result.push_str("+++\n");
    for key in OWNED_KEYS {
        if line_is_meaningful(key, edit) {
            result.push_str(&render_line(key, edit));
            result.push('\n');
        }
    }
    result.push_str("+++\n\n");
    result.push_str(&normalise_newlines(
        edit.body.trim_start_matches(['\r', '\n']),
        "\n",
    ));
    Some(result)
}

/// Rewrites every line ending in `s` to `newline`. CRLF, lone CR, and LF
/// are all treated as one line break, so input from any source lands on the
/// file's convention.
fn normalise_newlines(s: &str, newline: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\r' => {
                if chars.peek() == Some(&'\n') {
                    chars.next();
                }
                out.push_str(newline);
            }
            '\n' => out.push_str(newline),
            c => out.push(c),
        }
    }
    out
}

/// A filesystem- and URL-safe slug from a title: lowercase, ASCII letters
/// and digits, runs of everything else collapsed to a single hyphen.
pub fn slugify(title: &str) -> String {
    let mut slug = String::with_capacity(title.len());
    let mut pending_dash = false;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            if pending_dash && !slug.is_empty() {
                slug.push('-');
            }
            pending_dash = false;
            slug.push(ch.to_ascii_lowercase());
        } else {
            pending_dash = true;
        }
    }
    slug
}

/// The taxus filename for a post: `YYYY-MM-DD-slug.md`.
pub fn post_filename(date: &str, title: &str) -> String {
    format!("{date}-{}.md", slugify(title))
}

/// Validates a post filename: a dated stem of permitted characters with a
/// `.md` extension. Refuses path separators, `_index.md`, and anything that
/// is not a post.
pub fn is_post_filename(filename: &str) -> bool {
    let Some(stem) = filename.strip_suffix(".md") else {
        return false;
    };
    if filename.contains('/') || filename.contains('\\') || filename.contains("..") {
        return false;
    }
    // `YYYY-MM-DD-slug`: a real date prefix, a hyphen, and a slug stem.
    if stem.len() <= 10 || !is_valid_date(&stem[..10]) || stem.as_bytes()[10] != b'-' {
        return false;
    }
    let slug = &stem[11..];
    !slug.is_empty() && slug.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// Validates a `YYYY-MM-DD` date, including that it is a real calendar day.
pub fn is_valid_date(date: &str) -> bool {
    let b = date.as_bytes();
    if b.len() != 10
        || b[4] != b'-'
        || b[7] != b'-'
        || !b
            .iter()
            .enumerate()
            .all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
    {
        return false;
    }
    let (y, m, d) = (
        date[0..4].parse::<u32>().unwrap_or(0),
        date[5..7].parse::<u32>().unwrap_or(0),
        date[8..10].parse::<u32>().unwrap_or(0),
    );
    (1..=12).contains(&m) && (1..=31).contains(&d) && d <= days_in_month(y, m)
}

fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            let leap =
                year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400));
            if leap { 29 } else { 28 }
        }
        _ => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REAL: &str = "+++\ntitle = \"Re-opening the Hood on flux-limiter\"\ndate = 2026-10-17\ndescription = \"An audit.\"\ncategories = [\"Projects\"]\ntags = [\"rust\", \"flux-limiter\"]\ndraft = true\naliases = [\"/2026-10-17-reopening-the-hood-on-flux-limiter\"]\n+++\n\nBody text.\nMore.\n";

    fn real_edit() -> PostEdit {
        PostEdit {
            title: "Re-opening the Hood on flux-limiter".into(),
            date: "2026-10-17".into(),
            description: "An audit.".into(),
            categories: vec!["Projects".into()],
            tags: vec!["rust".into(), "flux-limiter".into()],
            draft: true,
            body: "Body text.\nMore.\n".into(),
        }
    }

    #[test]
    fn editing_nothing_is_byte_identical() {
        let split = split_post(REAL).unwrap();
        let edit = read_edit(&split.frontmatter);
        // `read_edit` never reads the body; carry it through unchanged.
        let edit = PostEdit {
            body: split.body.to_owned(),
            ..edit
        };
        assert_eq!(apply_edit(REAL, &edit).as_deref(), Some(REAL));
    }

    #[test]
    fn editing_is_idempotent() {
        let edit = PostEdit {
            title: "New title".into(),
            ..real_edit()
        };
        let once = apply_edit(REAL, &edit).unwrap();
        let twice = apply_edit(&once, &edit).unwrap();
        assert_eq!(once, twice);
    }

    #[test]
    fn unowned_keys_survive_every_edit() {
        let edit = PostEdit {
            title: "Changed".into(),
            draft: false,
            ..real_edit()
        };
        let out = apply_edit(REAL, &edit).unwrap();
        assert!(
            out.contains("aliases = [\"/2026-10-17-reopening-the-hood-on-flux-limiter\"]"),
            "aliases must be preserved verbatim"
        );
        assert!(out.contains("title = \"Changed\""));
        assert!(out.contains("draft = false"));
        assert!(!out.contains("draft = true"));
    }

    #[test]
    fn a_missing_key_is_inserted_in_canonical_order() {
        // Real post shape: no `draft` line at all.
        let raw = "+++\ntitle = \"Advent\"\ndate = 2026-11-26\ndescription = \"Puzzles.\"\ncategories = [\"Code Challenges\"]\ntags = [\"a\", \"b\"]\n+++\n\nBody.\n";
        let split = split_post(raw).unwrap();
        let mut edit = read_edit(&split.frontmatter);
        edit.draft = true;
        let out = apply_edit(raw, &edit).unwrap();
        assert!(
            out.contains("tags = [\"a\", \"b\"]\ndraft = true\n+++"),
            "{out}"
        );
        // And it went after the last present key, not before `title`.
        assert!(out.starts_with("+++\ntitle = \"Advent\"\n"));
    }

    #[test]
    fn a_missing_key_lands_before_the_key_that_follows_it() {
        // `description` missing: must be inserted between `date` and the
        // unowned `summary`, not appended after `draft`.
        let raw = "+++\ntitle = \"T\"\ndate = 2026-01-01\nsummary = \"keep me\"\ncategories = [\"C\"]\ndraft = false\n+++\n\nB.\n";
        let split = split_post(raw).unwrap();
        let mut edit = read_edit(&split.frontmatter);
        edit.description = "Added".into();
        edit.tags = vec!["t1".into()];
        let out = apply_edit(raw, &edit).unwrap();
        let fm = out.split("+++").nth(1).unwrap();
        let lines: Vec<&str> = fm.trim().lines().collect();
        let pos = |k: &str| lines.iter().position(|l| l.starts_with(k)).unwrap();
        assert!(pos("date") < pos("description") && pos("description") < pos("summary"));
        assert!(pos("tags") > pos("categories") && pos("tags") < pos("draft"));
    }

    #[test]
    fn a_missing_key_left_empty_is_not_inserted() {
        // No `description`, `draft`, or `tags` in the file; the edit leaves
        // them at their defaults. The file must not gain empty lines.
        let raw = "+++\ntitle = \"T\"\ndate = 2026-01-01\ncategories = [\"C\"]\n+++\n\nB.\n";
        let split = split_post(raw).unwrap();
        let edit = PostEdit {
            body: split.body.to_owned(),
            ..read_edit(&split.frontmatter)
        };
        assert_eq!(apply_edit(raw, &edit).as_deref(), Some(raw));
        // But a real value for a missing key is inserted.
        let edit = PostEdit {
            draft: true,
            ..edit
        };
        let out = apply_edit(raw, &edit).unwrap();
        assert!(
            out.contains(
                "categories = [\"C\"]
draft = true
+++"
            ),
            "{out}"
        );
    }

    #[test]
    fn an_empty_body_stays_empty() {
        // One real post ends at the fence with no body and no final
        // newline. The writer always terminates the fence line, so the
        // first save normalises that to a final newline — a deliberate,
        // one-time, POSIX-friendly change. Everything else is untouched,
        // and the result is stable from then on.
        let raw = "+++\r\ntitle = \"T\"\r\ndraft = true\r\n+++";
        let normalised = "+++\r\ntitle = \"T\"\r\ndraft = true\r\n+++\r\n";
        let split = split_post(raw).unwrap();
        let edit = PostEdit {
            body: split.body.to_owned(),
            ..read_edit(&split.frontmatter)
        };
        let out = apply_edit(raw, &edit).unwrap();
        assert_eq!(out, normalised);
        assert_eq!(
            apply_edit(&out, &edit).as_deref(),
            Some(out.as_str()),
            "stable"
        );
        // Editing a field still leaves the body absent.
        let edit = PostEdit {
            draft: false,
            ..edit
        };
        assert_eq!(
            apply_edit(raw, &edit).as_deref(),
            Some("+++\r\ntitle = \"T\"\r\ndraft = false\r\n+++\r\n")
        );
    }

    #[test]
    fn untouched_lines_are_carried_verbatim_including_their_quirks() {
        // A real post has `draft = false ` with a trailing space. Saving a
        // different field must not rewrite that line.
        let raw = "+++\ntitle = \"T\"\ndraft = false \ndraft_note = \"unowned\"\n+++\n\nB.\n";
        let split = split_post(raw).unwrap();
        let edit = PostEdit {
            title: "New".into(),
            body: split.body.to_owned(),
            ..read_edit(&split.frontmatter)
        };
        let out = apply_edit(raw, &edit).unwrap();
        assert!(
            out.contains(
                "draft = false 
"
            ),
            "{out:?}"
        );
        assert!(out.contains(
            "title = \"New\"
"
        ));
    }

    #[test]
    fn a_body_submitted_with_crlf_lands_in_the_files_own_style() {
        // Browsers normalise <textarea> to CRLF on submit. An LF post must
        // stay LF; a CRLF post must stay CRLF.
        let lf = "+++\ntitle = \"T\"\n+++\n\nOld.\n";
        let split = split_post(lf).unwrap();
        let edit = PostEdit {
            body: "New one.\r\nNew two.\r\n".into(),
            ..read_edit(&split.frontmatter)
        };
        let out = apply_edit(lf, &edit).unwrap();
        assert!(out.ends_with("+++\n\nNew one.\nNew two.\n"), "{out:?}");
        assert!(!out.contains('\r'), "{out:?}");

        let crlf = "+++\r\ntitle = \"T\"\r\n+++\r\n\r\nOld.\r\n";
        let out = apply_edit(crlf, &edit).unwrap();
        assert!(out.ends_with("New one.\r\nNew two.\r\n"), "{out:?}");
        assert!(!out.contains("\n") || out.contains("\r\n"), "{out:?}");
    }

    #[test]
    fn a_mixed_ending_file_still_parses_by_its_fence() {
        // Frontmatter in LF, body saved with CRLF: the fence decides.
        let raw = "+++\ntitle = \"T\"\n+++\n\nBody.\r\nMore.\r\n";
        let split = split_post(raw).unwrap();
        assert_eq!(split.newline, "\n");
        assert_eq!(split.frontmatter, vec!["title = \"T\""]);
        assert_eq!(split.body, "\nBody.\r\nMore.\r\n");
    }

    #[test]
    fn tag_order_is_preserved_not_resorted() {
        let raw =
            "+++\ntitle = \"T\"\ntags = [\"zeta\", \"alpha\", \"mid\"]\ndraft = false\n+++\n\nB.\n";
        let split = split_post(raw).unwrap();
        let edit = PostEdit {
            body: split.body.to_owned(),
            ..read_edit(&split.frontmatter)
        };
        assert_eq!(apply_edit(raw, &edit).as_deref(), Some(raw));
    }

    #[test]
    fn crlf_files_keep_their_line_endings() {
        let raw = REAL.replace('\n', "\r\n");
        let split = split_post(&raw).unwrap();
        assert_eq!(split.newline, "\r\n");
        let mut edit = read_edit(&split.frontmatter);
        edit.title = "CRLF".into();
        let out = apply_edit(&raw, &edit).unwrap();
        assert!(!out.contains("\n") || out.contains("\r\n"));
        assert!(out.contains("title = \"CRLF\"\r\n"));
        // A missing key inserted into a CRLF file uses CRLF too.
        assert!(out.contains("draft = true\r\n"));
    }

    #[test]
    fn an_untouched_body_keeps_its_exact_bytes() {
        let raw = "+++\ntitle = \"T\"\n+++\n\nLine one.\n\nLine three.   \nno trailing newline";
        let split = split_post(raw).unwrap();
        let edit = PostEdit {
            body: split.body.to_owned(),
            ..read_edit(&split.frontmatter)
        };
        assert_eq!(apply_edit(raw, &edit).as_deref(), Some(raw));
    }

    #[test]
    fn a_changed_body_is_written_with_taxus_separator() {
        let split = split_post(REAL).unwrap();
        let edit = PostEdit {
            body: "New body.\n".into(),
            ..read_edit(&split.frontmatter)
        };
        let out = apply_edit(REAL, &edit).unwrap();
        assert!(out.ends_with("+++\n\nNew body.\n"), "{out:?}");
    }

    #[test]
    fn special_characters_are_escaped_like_toml() {
        assert_eq!(toml_string("plain"), "\"plain\"");
        assert_eq!(toml_string("say \"hi\""), "\"say \\\"hi\\\"\"");
        assert_eq!(toml_string("back\\slash"), "\"back\\\\slash\"");
        assert_eq!(toml_string("line\nbreak"), "\"line\\nbreak\"");
        assert_eq!(toml_string("café — dash"), "\"café — dash\"");
    }

    #[test]
    fn lists_round_trip_through_toml() {
        let list = toml_list(["a", "two words", "x \"y\""].into_iter());
        assert_eq!(list, "[\"a\", \"two words\", \"x \\\"y\\\"\"]");
        assert_eq!(
            parse_toml_list(&list).unwrap(),
            vec!["a".to_string(), "two words".into(), "x \"y\"".into()]
        );
        assert_eq!(parse_toml_list("[]").unwrap(), Vec::<String>::new());
        assert!(parse_toml_list("not a list").is_none());
    }

    #[test]
    fn read_edit_understands_real_posts() {
        let split = split_post(REAL).unwrap();
        let edit = read_edit(&split.frontmatter);
        assert_eq!(edit.date, "2026-10-17", "unquoted TOML date read bare");
        assert!(edit.draft);
        assert_eq!(edit.categories.len(), 1);
        assert_eq!(edit.tags.len(), 2);
    }

    #[test]
    fn a_file_without_frontmatter_cannot_be_edited() {
        assert!(split_post("Just words.\n").is_none());
        assert!(split_post("+++\ntitle = \"x\"\n").is_none(), "unterminated");
        assert!(
            split_post("\n+++\ntitle = \"x\"\n+++\n").is_none(),
            "leading blank line"
        );
        assert!(apply_edit("no frontmatter", &PostEdit::default()).is_none());
    }

    #[test]
    fn comment_lines_in_frontmatter_are_not_keys() {
        assert_eq!(line_key("# draft = false"), None);
        assert_eq!(line_key("draft = false"), Some("draft"));
        assert_eq!(line_key("  date = 2026-01-01"), Some("date"));
        assert_eq!(line_key("not a pair"), None);
    }

    #[test]
    fn slugify_collapses_and_lowercases() {
        assert_eq!(
            slugify("Re-opening the Hood on flux-limiter"),
            "re-opening-the-hood-on-flux-limiter"
        );
        assert_eq!(slugify("  Hello, World!  "), "hello-world");
        assert_eq!(
            slugify("Win32 is the Floor: Notes"),
            "win32-is-the-floor-notes"
        );
        assert_eq!(slugify("a---b"), "a-b");
        assert_eq!(slugify("!!!"), "");
        assert_eq!(slugify("café"), "caf");
    }

    #[test]
    fn filenames_follow_the_taxus_convention() {
        assert_eq!(
            post_filename("2026-12-07", "Hello, World!"),
            "2026-12-07-hello-world.md"
        );
    }

    #[test]
    fn post_filenames_are_validated() {
        assert!(is_post_filename(
            "2026-10-21-reopening-the-hood-on-flux-limiter.md"
        ));
        assert!(
            !is_post_filename("_index.md"),
            "the section file is not a post"
        );
        assert!(!is_post_filename("../etc/passwd.md"));
        assert!(!is_post_filename("content/blog/x.md"));
        assert!(!is_post_filename("2026-10-21-bad name.md"));
        assert!(!is_post_filename("2026-10-21-no-extension"));
        assert!(!is_post_filename("20261021-no-dashes.md"));
        assert!(!is_post_filename("x.md"));
    }

    #[test]
    fn dates_are_validated_as_calendar_days() {
        assert!(is_valid_date("2026-12-07"));
        assert!(is_valid_date("2024-02-29"), "leap year");
        assert!(!is_valid_date("2023-02-29"));
        assert!(!is_valid_date("2026-13-01"));
        assert!(!is_valid_date("2026-00-10"));
        assert!(!is_valid_date("2026-04-31"));
        assert!(!is_valid_date("2026-4-6"));
        assert!(!is_valid_date("2026/04/06"));
        assert!(!is_valid_date("abcdefghij"));
    }

    // --- scaffolding a new post -------------------------------------------

    /// A new post with every field filled and a slug-safe title.
    fn full_edit() -> PostEdit {
        PostEdit {
            title: "A Fresh Post".into(),
            date: "2026-12-25".into(),
            description: "What it is about.".into(),
            categories: vec!["Rust".into()],
            tags: vec!["rust".into(), "web".into()],
            draft: true,
            body: "First line.\n\nSecond paragraph.\n".into(),
        }
    }

    #[test]
    fn a_new_post_has_taxus_shaped_frontmatter_and_a_body() {
        let raw = scaffold_post(&full_edit()).unwrap();
        assert_eq!(
            raw,
            "+++\n\
             title = \"A Fresh Post\"\n\
             date = 2026-12-25\n\
             description = \"What it is about.\"\n\
             categories = [\"Rust\"]\n\
             tags = [\"rust\", \"web\"]\n\
             draft = true\n\
             +++\n\
             \n\
             First line.\n\
             \n\
             Second paragraph.\n"
        );
    }

    #[test]
    fn an_empty_optionals_post_does_not_gain_empty_lines() {
        // No description, categories, or tags: the file must not carry
        // `description = ""` or `tags = []`. Taxus omits these for lean posts
        // and so do we. A new post starts as a draft unless told otherwise.
        let edit = PostEdit {
            title: "Lean".into(),
            date: "2026-12-25".into(),
            body: "Words.\n".into(),
            draft: false,
            ..PostEdit::default()
        };
        let raw = scaffold_post(&edit).unwrap();
        assert_eq!(
            raw,
            "+++\ntitle = \"Lean\"\ndate = 2026-12-25\n+++\n\nWords.\n"
        );
    }

    #[test]
    fn a_new_post_is_editable_by_the_surgical_editor() {
        // The scaffold must be a file `split_post` understands and
        // `apply_edit` can change — otherwise a post created here could
        // never be edited here. Saving it unchanged is byte-identical.
        let edit = full_edit();
        let raw = scaffold_post(&edit).unwrap();
        let split = split_post(&raw).unwrap();
        let read_back = PostEdit {
            body: split.body.trim_start_matches('\n').to_owned(),
            ..read_edit(&split.frontmatter)
        };
        assert_eq!(read_back.title, edit.title);
        assert_eq!(read_back.description, edit.description);
        assert_eq!(read_back.categories, edit.categories);
        assert_eq!(read_back.tags, edit.tags);
        assert!(read_back.draft);

        let same = PostEdit {
            body: split.body.to_owned(),
            ..read_edit(&split.frontmatter)
        };
        assert_eq!(apply_edit(&raw, &same).as_deref(), Some(raw.as_str()));
    }

    #[test]
    fn a_scaffolded_body_is_normalised_to_lf() {
        // The browser submits CRLF; a new file is always written LF, which
        // is what git and taxus expect for a fresh post.
        let edit = PostEdit {
            body: "One.\r\nTwo.\r\n".into(),
            ..full_edit()
        };
        let raw = scaffold_post(&edit).unwrap();
        assert!(raw.ends_with("+++\n\nOne.\nTwo.\n"), "{raw:?}");
        assert!(!raw.contains('\r'));
    }

    #[test]
    fn a_scaffold_has_a_trailing_newline_even_for_an_empty_body() {
        // A file with no body still ends cleanly after the separator.
        let edit = PostEdit {
            body: String::new(),
            ..full_edit()
        };
        let raw = scaffold_post(&edit).unwrap();
        assert!(raw.ends_with("+++\n\n"), "{raw:?}");
    }

    #[test]
    fn a_scaffold_without_a_title_or_date_is_refused() {
        let no_title = PostEdit {
            title: "  ".into(),
            ..full_edit()
        };
        assert!(scaffold_post(&no_title).is_none());
        let bad_date = PostEdit {
            date: "2026-02-30".into(),
            ..full_edit()
        };
        assert!(scaffold_post(&bad_date).is_none());
    }

    // --- toggling the draft flag -------------------------------------------

    /// Lines removed and lines added between two files, for a toggle's
    /// assertion. Compares as sets, so an inserted line does not make every
    /// later line look changed.
    fn diff_lines<'a>(before: &'a str, after: &'a str) -> (Vec<&'a str>, Vec<&'a str>) {
        let b: std::collections::BTreeSet<&str> = before.lines().collect();
        let a: std::collections::BTreeSet<&str> = after.lines().collect();
        (
            b.difference(&a).copied().collect(),
            a.difference(&b).copied().collect(),
        )
    }

    #[test]
    fn toggling_a_draft_line_off_changes_only_that_line() {
        let out = toggle_draft(REAL).unwrap();
        assert_eq!(
            diff_lines(REAL, &out),
            (vec!["draft = true"], vec!["draft = false"]),
            "exactly one line, everything else byte-identical"
        );
    }

    #[test]
    fn toggling_a_published_post_on_changes_only_that_line() {
        let raw = "+++\ntitle = \"Live\"\ndate = 2026-01-01\ndraft = false\naliases = [\"/x\"]\n+++\n\nBody.\n";
        let out = toggle_draft(raw).unwrap();
        assert_eq!(
            diff_lines(raw, &out),
            (vec!["draft = false"], vec!["draft = true"])
        );
        assert!(
            out.contains("aliases = [\"/x\"]\n"),
            "unowned lines untouched"
        );
    }

    #[test]
    fn toggling_a_post_with_no_draft_line_gains_one_in_place() {
        // Most real posts have no `draft` line at all: absent means
        // published. Toggling must insert `draft = true` at the canonical
        // position — after every recognised key, here the end of the
        // block — and change nothing else.
        let raw = "+++\ntitle = \"Advent\"\ndate = 2026-11-26\ndescription = \"Puzzles.\"\ncategories = [\"Code Challenges\"]\ntags = [\"a\"]\naliases = [\"/2026-11-26-advent\"]\n+++\n\nBody.\n";
        let out = toggle_draft(raw).unwrap();
        assert_eq!(
            out,
            "+++\ntitle = \"Advent\"\ndate = 2026-11-26\ndescription = \"Puzzles.\"\ncategories = [\"Code Challenges\"]\ntags = [\"a\"]\naliases = [\"/2026-11-26-advent\"]\ndraft = true\n+++\n\nBody.\n",
            "one line inserted, before the closing fence"
        );
        // And back off again: the line becomes `false` rather than being
        // removed, which is explicit and what the editor would write.
        let back = toggle_draft(&out).unwrap();
        assert!(
            back.contains("aliases = [\"/2026-11-26-advent\"]\ndraft = false\n+++"),
            "{back}"
        );
    }

    #[test]
    fn a_file_without_frontmatter_cannot_be_toggled() {
        assert!(toggle_draft("Just words.\n").is_none());
    }

    #[test]
    fn toggling_twice_is_the_identity() {
        assert_eq!(toggle_draft(&toggle_draft(REAL).unwrap()).unwrap(), REAL);
        let no_line = "+++\ntitle = \"T\"\ndate = 2026-01-01\n+++\n\nB.\n";
        let twice = toggle_draft(&toggle_draft(no_line).unwrap()).unwrap();
        // The round trip leaves the explicit `false` behind; that is the
        // one asymmetry, and it is what the editor writes too.
        assert!(twice.contains("draft = false\n"));
        assert_eq!(
            diff_lines(no_line, &twice),
            (vec![], vec!["draft = false"]),
            "the only new line is the explicit false"
        );
    }

    #[test]
    fn a_trailing_space_on_the_draft_line_survives_a_toggle_of_another_field() {
        // (Documents that `apply_edit`, not `toggle_draft`, is the path
        // that preserves such quirks; a toggle necessarily rewrites the
        // line, which is the one byte-level change the user asked for.)
        let raw = "+++\ntitle = \"T\"\ndate = 2026-01-01\ndraft = false \n+++\n\nB.\n";
        let split = split_post(raw).unwrap();
        let mut edit = read_edit(&split.frontmatter);
        edit.body = split.body.to_owned();
        edit.title = "Changed".into();
        let out = apply_edit(raw, &edit).unwrap();
        assert!(
            out.contains("draft = false \n"),
            "quirk kept when untouched"
        );
    }
}
