set shell := ["bash", "-euo", "pipefail", "-c"]
set windows-shell := ["C:\\Program Files\\Git\\bin\\bash.exe", "-euo", "pipefail", "-c"]

taxus_git := "https://github.com/crustyrustacean/taxus.git"
taxus_rev := "3497ce97"

# List available recipes
default:
    @just --list

# Run full CI across both static site and backend server
ci: ci-site ci-server

# Install pinned taxus CLI and wasm target
install-taxus:
    rustup target add wasm32-unknown-unknown
    cargo install --git {{ taxus_git }} --rev {{ taxus_rev }} --locked --features typescript --bin taxus taxus-cli --force

# Install all local CI tools (taxus, cargo-nextest, cargo-deny)
install-tools: install-taxus
    @command -v cargo-nextest >/dev/null 2>&1 || cargo install cargo-nextest --locked
    @command -v cargo-deny >/dev/null 2>&1 || cargo install cargo-deny --locked

# Build static site via Taxus
site-build:
    taxus clean
    taxus build

# Verify required generated static site outputs exist and are non-empty
site-verify:
    #!/usr/bin/env bash
    set -euo pipefail
    required=(
      dist/index.html
      dist/404.html
      dist/feed.xml
      dist/sitemap.xml
      dist/robots.txt
      dist/css/main.css
      dist/wasm/client.js
      dist/wasm/client_bg.wasm
      dist/search_index.bin
      dist/static/ts/main.js
      dist/static/ts/theme.js
    )
    for f in "${required[@]}"; do
      if [ ! -s "$f" ]; then
        echo "Missing or empty build artifact: $f" >&2
        exit 1
      fi
    done
    # Taxus renders a page with no metadata, silently, when its frontmatter is
    # malformed. Check the source and the rendered titles so CI catches it.
    python3 scripts/check_frontmatter.py --dist dist

# Run static site CI (build + verify artifacts)
ci-site: site-build site-verify

# Check Rust formatting in server/
[working-directory: 'server']
server-fmt:
    cargo fmt --all -- --check

# Run Clippy with warnings denied in server/
[working-directory: 'server']
server-clippy:
    cargo clippy --all-targets --all-features --locked -- -D warnings

# Run unit, integration, and doc tests in server/
[working-directory: 'server']
server-test:
    cargo nextest run --all-targets --locked
    cargo test --doc --locked

# Run dependency advisory and license checks in server/
[working-directory: 'server']
server-deny:
    cargo deny check

# Run backend server CI (fmt, clippy, tests, cargo-deny)
ci-server: server-fmt server-clippy server-test server-deny

# Browser-level check of the control panel
#
# Starts the real server (examples/browser_probe.rs) with an in-memory content
# source, drives it in headless Chrome, and asserts Datastar rendered the
# posts table. This is the check that catches a bundle that never runs, an
# attribute the bundle does not know, or a response the client rejects —
# none of which `curl` or the integration tests can see.
#
# Needs: Node 22+ and Chrome/Chromium. Local only; not part of ci-server.
browser-check port="8392" cdp_port="9333":
    #!/usr/bin/env bash
    set -euo pipefail
    app_pid=""
    chrome_pid=""
    cleanup() {
      for pid in "$chrome_pid" "$app_pid"; do
        [ -n "$pid" ] && kill "$pid" 2>/dev/null || true
      done
      # Chrome holds its profile files open; only remove once it has exited.
      [ -n "$chrome_pid" ] && wait "$chrome_pid" 2>/dev/null || true
      rm -r /tmp/jmd-browser-check 2>/dev/null || true
    }
    trap cleanup EXIT

    chrome=""
    for candidate in "${CHROME_PATH:-}" "/c/Program Files/Google/Chrome/Application/chrome.exe" \
      "/c/Program Files (x86)/Google/Chrome/Application/chrome.exe" \
      /usr/bin/google-chrome /usr/bin/chromium /Applications/Google\ Chrome.app/Contents/MacOS/Google\ Chrome; do
      [ -n "$candidate" ] && [ -x "$candidate" ] && chrome="$candidate" && break
    done
    [ -n "$chrome" ] || { echo "Chrome not found; set CHROME_PATH" >&2; exit 1; }
    command -v node >/dev/null || { echo "node not found (need 22+)" >&2; exit 1; }

    # A fixed, named scratch directory under /tmp rather than mktemp: the
    # cleanup can then name the exact path instead of deleting a variable.
    rm -r /tmp/jmd-browser-check 2>/dev/null || true
    mkdir -p /tmp/jmd-browser-check
    profile="$(cygpath -w /tmp/jmd-browser-check 2>/dev/null || echo /tmp/jmd-browser-check)"

    # The probe reads configuration/*.toml relative to its working directory.
    cd server
    cargo build --quiet --example browser_probe
    "./target/debug/examples/browser_probe{{exe_ext}}" "{{port}}" &
    app_pid=$!
    for _ in $(seq 1 50); do
      curl -fsS "http://127.0.0.1:{{port}}/api/v1/health_check" >/dev/null 2>&1 && break
      sleep 0.2
    done

    "$chrome" --headless=new --disable-gpu --no-first-run --no-default-browser-check \
      --remote-debugging-port={{cdp_port}} --user-data-dir="$profile" \
      "about:blank" >/dev/null 2>&1 &
    chrome_pid=$!
    for _ in $(seq 1 50); do
      curl -fsS "http://127.0.0.1:{{cdp_port}}/json/version" >/dev/null 2>&1 && break
      sleep 0.2
    done

    node scripts/browser-check.mjs "http://127.0.0.1:{{port}}" "{{cdp_port}}"

exe_ext := if os() == "windows" { ".exe" } else { "" }

# Build the server Docker image locally
server-docker:
    docker build -t jeff-mitchell-dev-server:ci ./server

# Opt in to the tracked pre-push git hook
setup-hooks:
    git config core.hooksPath .githooks
    chmod +x .githooks/pre-push
