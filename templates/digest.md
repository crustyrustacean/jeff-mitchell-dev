<!--
HACKER NEWS RUST DIGEST — TEMPLATE
Delete this comment block before you save the file. For weekly automated digests.

FILENAME (also the slug): YYYY-MM-DD-hacker-news-rust-digest-<month>-<DD>-YYYY.md
  Month lowercase and spelled out, day zero-padded: 2026-12-21-hacker-news-rust-digest-december-21-2026.md
  Save it in content/blog/.

FRONTMATTER RULES — the parser is strict, and a broken block silently publishes a page with no title or tags.
  1. The first line and the closing line are exactly three plus signs: +++
     No space before or after. Not four. This is the most common mistake.
  2. Keep the keys and their order exactly as below. Every value in double quotes.
  3. Arrays are written ["like", "this"]. Close every bracket.
  4. aliases is exactly ["/" + the filename without .md]. Example:
     aliases = ["/2026-12-21-hacker-news-rust-digest-december-21-2026"]
  5. Do not add trailing spaces to any line.
  6. No {{ or <!-- may remain anywhere in the saved file.

BODY RULES
  4 to 6 stories. For each one, and nothing else between stories:
    ## <headline as a statement>
    <one paragraph: what it is, why it matters to Rust, points and comments>
    [HN Discussion](<news.ycombinator.com item URL>) | [Article](<the linked article>)
  Leave a blank line between every block. No bullet lists, no images, no code.
  End with a --- line and one closing paragraph beginning "The through-line" or "The week's".
  Write in Jeff's voice: first person, plain, a little dry. No emoji.
-->
+++
title = "Hacker News Rust Digest — <Month> <DD>, <YYYY>"
date = <YYYY-MM-DD>
description = "<one sentence naming the lead story and two others>"
categories = ["Digest"]
tags = ["rust", "hacker-news", "<slug for story 1>", "<slug for story 2>", "<slug for story 3>"]
draft = false
aliases = ["/<YYYY-MM-DD-hacker-news-rust-digest-<month>-<dd>-<yyyy>"]
+++

<intro paragraph: one or two sentences on what the week was dominated by, naming the lead story and the runners-up>

## <Story 1 headline>

<what it is, why it matters, engagement numbers>

[HN Discussion](https://news.ycombinator.com/item?id=<id>) | [Article](<url>)

## <Story 2 headline>

<what it is, why it matters, engagement numbers>

[HN Discussion](https://news.ycombinator.com/item?id=<id>) | [Article](<url>)

## <Story 3 headline>

<what it is, why it matters, engagement numbers>

[HN Discussion](https://news.ycombinator.com/item?id=<id>) | [Article](<url>)

---

<closing paragraph: the thread connecting the stories>
