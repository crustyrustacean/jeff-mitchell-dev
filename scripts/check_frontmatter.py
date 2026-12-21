#!/usr/bin/env python3
"""Validate Markdown frontmatter, and optionally the pages Taxus rendered from it.

Taxus builds a page with empty metadata when it cannot parse the frontmatter,
and reports nothing, so a malformed block reaches the site silently. This
script fails instead.

Per file:
  * the first line and the closing delimiter are exactly `+++` (CRLF or LF
    line endings are fine; trailing spaces or tabs are not)
  * the block parses as TOML
  * `title` is a non-empty string; posts also need `description`
  * `date`, `draft`, `categories`, `tags`, `aliases` have the right types
  * Hacker News digests additionally: every expected key is set, the category
    is Digest, `aliases` is ["/<filename without .md>"], and no template
    placeholder (`{{`) or HTML comment (`<!--`) was left behind

With --dist, each non-draft page must also exist in the build output with a
<title> that contains its frontmatter title.

Usage: scripts/check_frontmatter.py [--dist DIR] [FILE ...]
With no FILE, every .md file under content/ is checked.
"""
from __future__ import annotations

import argparse
import html
import re
import sys
from datetime import date
from pathlib import Path

try:
    import tomllib
except ModuleNotFoundError:  # Python < 3.11
    import tomli as tomllib  # type: ignore[no-redef]

ROOT = Path(__file__).resolve().parent.parent
CONTENT = ROOT / "content"
DELIM = b"+++"
DATE_PREFIX = re.compile(r"^\d{4}-\d{2}-\d{2}-")
DIGEST = "hacker-news-rust-digest"
LIST_KEYS = ("categories", "tags", "aliases")


class Problem(Exception):
    pass


def split_frontmatter(raw: bytes) -> dict:
    lines = [l[:-1] if l.endswith(b"\r") else l for l in raw.split(b"\n")]
    if not lines or lines[0] != DELIM:
        got = repr(lines[0][:20]) if lines else "nothing"
        raise Problem(f"first line must be exactly `+++` with no trailing whitespace; got {got}")
    end = next((i for i, line in enumerate(lines[1:], start=1) if line == DELIM), None)
    if end is None:
        raise Problem("no closing `+++` line (a delimiter with trailing whitespace does not count)")
    try:
        return tomllib.loads(b"\n".join(lines[1:end]).decode("utf-8"))
    except tomllib.TOMLDecodeError as exc:
        raise Problem(f"invalid TOML: {exc}") from None
    except UnicodeDecodeError as exc:
        raise Problem(f"not valid UTF-8: {exc}") from None


def is_post(path: Path) -> bool:
    return path.name != "_index.md"


def check_metadata(data: dict, path: Path, raw_text: str) -> None:
    title = data.get("title")
    if not isinstance(title, str) or not title.strip():
        raise Problem("`title` must be a non-empty string")
    if is_post(path):
        desc = data.get("description")
        if not isinstance(desc, str) or not desc.strip():
            raise Problem("`description` must be a non-empty string")
    if "date" in data and not isinstance(data["date"], date):
        raise Problem("`date` must be a date such as 2026-12-21")
    if "draft" in data and not isinstance(data["draft"], bool):
        raise Problem("`draft` must be true or false")
    for key in LIST_KEYS:
        if key in data:
            value = data[key]
            if not (isinstance(value, list) and all(isinstance(v, str) for v in value)):
                raise Problem(f"`{key}` must be an array of strings, e.g. {key} = [\"rust\"]")
    if DIGEST in path.name:
        check_digest(data, path, raw_text)


def check_digest(data: dict, path: Path, raw_text: str) -> None:
    for key in ("date", "categories", "tags", "draft", "aliases"):
        if key not in data:
            raise Problem(f"a digest must set `{key}`")
    if "Digest" not in data["categories"]:
        raise Problem('a digest must have categories = ["Digest"]')
    expected = [f"/{path.stem}"]
    if data["aliases"] != expected:
        raise Problem(f"a digest's `aliases` must be {expected}")
    for residue in ("{{", "<!--"):
        if residue in raw_text:
            raise Problem(f"unfilled template: `{residue}` is still in the file")


def rendered_page(path: Path, dist: Path) -> Path:
    rel = path.relative_to(CONTENT).with_suffix("")
    if not is_post(path):
        return dist / rel.parent / "index.html"
    return dist / rel.with_name(DATE_PREFIX.sub("", rel.name)) / "index.html"


def check_rendered(path: Path, data: dict, dist: Path) -> None:
    """A page Taxus rendered with no metadata has an empty <title>."""
    if data.get("draft") is True or not is_post(path):
        return  # section pages set their own <title> in the template
    page = rendered_page(path, dist)
    try:
        out = page.read_text(encoding="utf-8")
    except OSError:
        raise Problem(f"no rendered page at {page.as_posix()}") from None
    m = re.search(r"<title>(.*?)</title>", out, re.S)
    shown = html.unescape(m.group(1)).strip() if m else ""
    if data["title"] not in shown:
        raise Problem(f"rendered <title> is {shown!r}; expected it to contain {data['title']!r}")


def resolve(p: Path) -> Path:
    """Accept an absolute path, a repo-relative path, or a path under content/."""
    if p.is_absolute() or p.exists():
        return p.resolve()
    return (CONTENT / p).resolve()


def main(argv: list[str]) -> int:
    ap = argparse.ArgumentParser(description="Validate frontmatter and rendered titles.")
    ap.add_argument("paths", nargs="*", help="Markdown files (default: all of content/)")
    ap.add_argument("--dist", type=Path, help="also check the pages rendered into this directory")
    args = ap.parse_args(argv[1:])
    paths = [resolve(p) for p in map(Path, args.paths)]
    if not paths:
        paths = sorted(p for p in CONTENT.rglob("*.md") if p.is_file())
    if not paths:
        # An empty run must not look like a pass to an agent.
        print(f"frontmatter: no Markdown files found under {CONTENT.as_posix()}", file=sys.stderr)
        return 1
    failures = []
    for p in paths:
        name = p.relative_to(ROOT).as_posix() if p.is_relative_to(ROOT) else p.as_posix()
        try:
            raw = p.read_bytes()
            data = split_frontmatter(raw)
            check_metadata(data, p, raw.decode("utf-8"))
            if args.dist:
                check_rendered(p, data, args.dist.resolve())
        except Problem as exc:
            failures.append(f"{name}: {exc}")
        except (OSError, UnicodeDecodeError, ValueError) as exc:
            failures.append(f"{name}: {exc}")
    for msg in failures:
        print(f"frontmatter: {msg}", file=sys.stderr)
    if failures:
        print(f"frontmatter: {len(failures)} of {len(paths)} file(s) failed", file=sys.stderr)
        return 1
    what = "frontmatter and rendered titles" if args.dist else "frontmatter"
    print(f"frontmatter: {len(paths)} file(s) ok ({what})")
    return 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
