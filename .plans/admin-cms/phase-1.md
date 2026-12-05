# Admin CMS — Phase 1: Auth + Post List

## Decision: no database

For one person, auth is two config values, not a dataset:

- **The credential** is a single argon2 PHC-format hash — it lives in a fly secret (`APP_AUTH__PASSWORD_HASH`), which *is* its storage.
- **Sessions** are stateless **signed cookies** via `actix-session` (CookieSessionStore): the server holds nothing; the cookie carries an encrypted/signed payload, verified by a 32-byte key from `APP_AUTH__SESSION_KEY`.

What this trades away: no per-session server-side revocation (a stolen cookie is valid until expiry or key rotation — and `fly secrets set` restarts machines, so rotation is one command). Git history is the content backup and the blast radius of a leaked session is "someone could edit my blog," which is acceptable for a single-author admin. The day we want per-session revocation, audit logs, or multiple users is the day a tiny session store (SQLite on a fly volume) appears — not before.

## Simplifications taken

1. **`actix-session` over hand-rolled HMAC** — signed cookies are exactly what its cookie store does; battle-tested, avoids subtle mistakes (constant-time tag comparison, nonce handling).
2. **Password-only login form** — there is one user; a username field is theater.
3. **Login rate limiting via `flux-limiter`** (crusty's own GCRA crate, 0.9.1) instead of a hand-rolled counter — keyed, lock-free, and its decision metadata maps directly onto HTTP (`Retry-After`).

## Secrets layout

| Environment | Where | Values |
|---|---|---|
| local dev | `configuration/local.toml` (committed, dev-only) | throwaway dev hash + key |
| production | `fly secrets set APP_AUTH__PASSWORD_HASH=… APP_AUTH__SESSION_KEY=…` | strong hash + `head -c 32 /dev/urandom | base64` |

Fits the existing confik chain: new `[auth]` section in `Settings` via `#[derive(Configuration)]`; `octocrab` PAT later rides the same path as `APP_GITHUB__TOKEN`.

## Milestones

### M1 — Auth skeleton (shippable alone)

- `[auth]` in `Settings`: `password_hash` (PHC string), `session_key` (base64, 32 bytes), `max_age_secs`.
- `actix-web` cookie-session middleware; login/logout routes:
  - `GET /admin/login` — Tera form
  - `POST /admin/login` — argon2 verify (`argon2` + `password-hash` crates) → session set → redirect `/admin`
  - `POST /admin/logout` — session destroy → redirect login
- Auth guard on `/admin/*`: no valid session → redirect to login.
- Login rate limit: `flux-limiter` keyed by client `IpAddr` — GCRA tuned to roughly 5 requests / burst 5 against `POST /admin/login`; on denial respond `429 Too Many Requests` with `Retry-After` from `decision.retry_after_seconds`. Live in `web::Data`; periodic cleanup of idle IPs via the crate's cleanup API. Rate limiting fires before argon2 runs, closing the expensive-hash DoS door. **Key extraction: trust `Fly-Client-IP`** (set by fly's edge, not spoofable from outside) with `peer_addr` fallback — behind fly's proxy, `peer_addr` alone would merge all visitors into one bucket.
- Templates: `base_admin.html` shell + `login.html`.
- Tests: login roundtrip; wrong password rejected; guard redirects unauthenticated; tampered cookie rejected; throttle engages.

### M2 — GitHub read path

- `[github]` in `Settings`: `owner`, `repo`, `branch`, `token` (fine-grained PAT, contents:read for now).
- `octocrab` client built once into app data; `PostsService::list()` → contents API over `content/blog/*.md`.
- Frontmatter parse: `toml` crate over the `+++` block; per-row tolerant errors (bad frontmatter shows as a row with an error badge, never a 500).
- `GET /admin` — posts table: title, date, draft badge, slug, size. Datastar refresh button hitting `GET /admin/fragments/posts` (partial template swap).
- Tests: list rendering with mock data shape; malformed frontmatter row renders error badge; auth guard covers the new routes.

### M3 — Panel polish

- Flash messages (login success/failure, refresh errors) in the Datastar style already present in `server/static/`.
- Empty state, loading state for the posts fragment.
- Docs touch: README backend section notes the panel + secrets setup.

## Workflow

Feature branch → PR → `ci-cd.yml` PR gate (fmt, clippy, nextest, cargo-deny) → merge to `trunk` → auto-deploy to fly.io. Each milestone lands as its own PR; M1 is useful and testable with no GitHub integration at all.

## New dependencies (phase 1)

`actix-session` (cookies feature), `argon2` + `password-hash`, `flux-limiter = "0.9.1"` (M1), `octocrab` (M2), `toml` (M2). No database, no migration tooling, no ORM.

## Explicitly deferred

Write path (Phase 2: Contents API create/update with sha-based optimistic concurrency), editor UI, preview, image uploads, non-blog content sections, Cloudflare branch previews.
