// server/scripts/browser-check.mjs
//
// Browser-level check of the control panel, for `just browser-check`.
//
// The integration tests prove the *server* side (routes, SSE wire format,
// templates). This proves the *page*: a real browser loads the shell, Datastar
// actually runs, fetches the posts fragment, and morphs the table into the
// DOM. Those are exactly the bugs curl cannot see — a bundle that never
// executes, an attribute the bundle doesn't recognise, a content-type the
// client rejects.
//
// Usage: node browser-check.mjs <base-url> <chrome-cdp-port> [password]
// Requires Node 22+ (global WebSocket) and a Chrome/Chromium already running
// with --remote-debugging-port=<chrome-cdp-port>.

const [baseUrl, cdpPort, password = "correct-horse-battery-staple"] =
  process.argv.slice(2);
if (!baseUrl || !cdpPort) {
  console.error("usage: browser-check.mjs <base-url> <cdp-port> [password]");
  process.exit(2);
}

const ROWS_EXPECTED = 3;
const MARKER = "PROBE TITLE";
const WAIT_MS = 20_000;

// --- tiny CDP client -------------------------------------------------------
process.on("uncaughtException", (error) => {
  console.error(`browser-check: FAIL — ${error.message}`);
  process.exit(1);
});

const targets = await (await fetch(`http://127.0.0.1:${cdpPort}/json`)).json();
const page = targets.find((t) => t.type === "page");
if (!page) {
  fail(`no page target on CDP port ${cdpPort} — is Chrome running with --remote-debugging-port?`);
}
const ws = new WebSocket(page.webSocketDebuggerUrl);
await new Promise((resolve, reject) => {
  ws.onopen = resolve;
  ws.onerror = () => reject(new Error(`cannot connect to CDP at port ${cdpPort}`));
});
let nextId = 0;
const pending = new Map();
ws.onmessage = (event) => {
  const message = JSON.parse(event.data);
  const waiter = pending.get(message.id);
  if (waiter) {
    pending.delete(message.id);
    waiter(message);
  }
};
const send = (method, params = {}) =>
  new Promise((resolve) => {
    const id = ++nextId;
    pending.set(id, resolve);
    ws.send(JSON.stringify({ id, method, params }));
  });
const evaluate = async (expression) => {
  const result = await send("Runtime.evaluate", {
    expression,
    returnByValue: true,
    awaitPromise: true,
  });
  if (result.result?.exceptionDetails) {
    throw new Error(
      `page script failed: ${result.result.exceptionDetails.text} ${JSON.stringify(result.result.exceptionDetails.exception?.description ?? "")}`,
    );
  }
  return result.result.result.value;
};
const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

// Capture page errors so a failing bundle is reported, not silently ignored.
const consoleErrors = [];
send("Runtime.enable");
ws.addEventListener("message", (event) => {
  const message = JSON.parse(event.data);
  if (message.method === "Runtime.exceptionThrown") {
    consoleErrors.push(
      message.params.exceptionDetails.exception?.description ??
        message.params.exceptionDetails.text,
    );
  }
  if (message.method === "Runtime.consoleAPICalled" && message.params.type === "error") {
    consoleErrors.push(
      message.params.args.map((a) => a.value ?? a.description ?? "").join(" "),
    );
  }
});

function fail(message) {
  console.error(`browser-check: FAIL — ${message}`);
  send("Browser.close").catch(() => {});
  setTimeout(() => process.exit(1), 300);
}

// --- the check -------------------------------------------------------------
// 1. Log in through the real form. Datastar and the fetch need the session
//    cookie, so the browser — not this script — has to hold it.
await send("Page.navigate", { url: `${baseUrl}/admin/login` });
await waitFor("login form", `!!document.querySelector('form[action="/admin/login"] input[name="password"]')`);
await evaluate(`(() => {
  document.querySelector('input[name="password"]').value = ${JSON.stringify(password)};
  document.querySelector('form[action="/admin/login"]').submit();
  return true;
})()`);

// 2. Land on the panel and wait for Datastar to replace the loading state.
await waitFor("control panel after login", `location.pathname === "/admin" && !!document.querySelector("#posts-table")`);
const loaded = await waitFor(
  "posts table",
  `document.querySelectorAll("#posts-table tbody tr").length >= ${ROWS_EXPECTED}`,
  WAIT_MS,
);

// 3. Read the DOM back and assert on what a visitor would see.
const rows = await evaluate(
  `[...document.querySelectorAll("#posts-table tbody tr")].map((r) => r.innerText.replace(/\\s+/g, " "))`,
);
const stillLoading = await evaluate(
  `document.body.innerText.includes("Loading posts")`,
);
const draftBadges = await evaluate(
  `document.querySelectorAll("#posts-table .badge-draft").length`,
);

console.log(`rows rendered:   ${rows.length}`);
for (const row of rows) console.log(`  · ${row}`);
console.log(`still loading:   ${stillLoading}`);
console.log(`draft badges:    ${draftBadges}`);
console.log(`page errors:     ${consoleErrors.length}`);
for (const error of consoleErrors) console.log(`  ! ${error.split("\n")[0]}`);

if (!loaded) fail(`expected ${ROWS_EXPECTED} rows within ${WAIT_MS / 1000}s`);
if (stillLoading) fail('"Loading posts" placeholder is still on screen');
if (!rows.every((row) => row.includes(MARKER))) {
  fail(`rows do not carry the fixture marker "${MARKER}"`);
}
if (draftBadges !== 1) fail(`expected exactly 1 draft badge, found ${draftBadges}`);
if (consoleErrors.length) fail("the page raised console errors");
console.log("list: OK");

// --- the editor, end to end ------------------------------------------------
// Open it from the table's own link (so the href is proven, not assumed),
// check it is pre-filled, change the title, save, and confirm the save
// landed by reading the new title back from the list and the editor.
await evaluate(`document.querySelector('a[href*="/admin/posts/"][href$="/edit"]').click()`);
await waitFor("the editor", `location.pathname.endsWith("/edit") && !!document.querySelector("form.editor-form")`);
const prefilled = await evaluate(`({
  title: document.querySelector("#title").value,
  date: document.querySelector("#date").value,
  body: document.querySelector("#body").value,
  sha: document.querySelector("input[name=sha]").value.length,
  hasAliasesText: document.body.innerText.includes("aliases ="),
})`);
console.log(`editor pre-filled:   title=${JSON.stringify(prefilled.title)} date=${prefilled.date} sha=${prefilled.sha}ch`);
if (prefilled.title !== "PROBE TITLE 0") fail(`editor title not pre-filled: ${prefilled.title}`);
if (prefilled.date !== "2026-12-05") fail(`editor date not pre-filled: ${prefilled.date}`);
if (prefilled.sha !== 40) fail(`editor carries no blob SHA (got ${prefilled.sha} chars)`);
if (prefilled.hasAliasesText) fail("frontmatter leaked into the body textarea");

// Type a new title and submit the form the way a user would.
await evaluate(`(() => {
  const t = document.querySelector("#title");
  t.value = "PROBE TITLE EDITED";
  t.dispatchEvent(new Event("input", { bubbles: true }));
  document.querySelector("form.editor-form button[type=submit]").click();
  return true;
})()`);
await waitFor("redirect back to the list after save", `location.pathname === "/admin" && location.search.includes("saved=")`);
await waitFor("the list after save", `document.body.innerText.includes("PROBE TITLE EDITED")`, WAIT_MS);
console.log("save:                redirected to list, new title visible");

// Re-open the editor: the persisted value reads back, and the body is intact.
// The list is Datastar-loaded after the redirect, so the link needs a
// moment to exist before it can be clicked.
await waitFor("the edited row's link", `[...document.querySelectorAll('a[href$="/edit"]')].some(a => a.textContent.includes("EDITED"))`);
await evaluate(`[...document.querySelectorAll('a[href$="/edit"]')].find(a => a.textContent.includes("EDITED")).click()`);
await waitFor(
  "the editor again",
  `location.pathname.endsWith("/edit") && document.querySelector("#title")?.value === "PROBE TITLE EDITED"`,
);
const after = await evaluate(`({
  body: document.querySelector("#body").value,
  date: document.querySelector("#date").value,
})`);
if (after.body !== "Body of PROBE TITLE 0." + String.fromCharCode(10)) fail(`body changed unexpectedly: ${JSON.stringify(after.body)}`);
if (after.date !== "2026-12-05") fail(`date changed unexpectedly: ${after.date}`);
console.log("read-back:           title persisted, body and date untouched");

// --- create → publish → delete, the full lifecycle ---------------------------
// The new post's title is unique per run so a stale fixture from an aborted
// run can never collide with it.
const STAMP = Date.now().toString(36);
const NEW_TITLE = `PROBE CREATED ${STAMP}`;
const NEW_FILENAME = `2026-12-25-probe-created-${STAMP}.md`;

// Create: back to the list, then through its own "+ New post" link.
await evaluate(`document.querySelector('a.editor-back').click()`);
await waitFor("the list", `location.pathname === "/admin" && !!document.querySelector('a[href="/admin/posts/new"]')`, WAIT_MS);
await evaluate(`document.querySelector('a[href="/admin/posts/new"]').click()`);
await waitFor("the new-post page", `location.pathname === "/admin/posts/new" && !!document.querySelector("form.editor-form")`);
const blank = await evaluate(`({
  title: document.querySelector("#title").value,
  draft: document.querySelector("#draft").checked,
  date: document.querySelector("#date").value,
  hasSha: !!document.querySelector("input[name=sha]"),
  button: document.querySelector("form.editor-form button[type=submit]").textContent,
})`);
console.log(`new post page:       blank=${blank.title === ""} draft=${blank.draft} date=${blank.date} sha=${blank.hasSha} button="${blank.button}"`);
if (blank.title !== "") fail("new post title is not blank");
if (!blank.draft) fail("a new post does not default to draft");
if (blank.hasSha) fail("the create form carries a SHA; there is nothing to be concurrent with");
if (blank.button !== "Create draft") fail(`unexpected button label: ${blank.button}`);

await evaluate(`(() => {
  const set = (sel, v) => { const el = document.querySelector(sel); el.value = v; el.dispatchEvent(new Event("input", { bubbles: true })); };
  set("#title", ${JSON.stringify(NEW_TITLE)});
  set("#date", "2026-12-25");
  set("#body", "Created by the browser check.\\n\\nSecond paragraph.\\n");
  document.querySelector("form.editor-form button[type=submit]").click();
  return true;
})()`);
await waitFor(
  "the new post's editor after create",
  `location.pathname.endsWith(${JSON.stringify(`/${NEW_FILENAME}/edit`)}) && location.search.includes("created=1")`,
);
console.log("create:              landed on the new post's editor, ?created=1");

// Back to the list: the new post is there, flagged draft, newest first.
await evaluate(`document.querySelector('a.editor-back').click()`);
await waitFor("the list with the new post", `location.pathname === "/admin" && document.body.innerText.includes(${JSON.stringify(NEW_TITLE)})`, WAIT_MS);
const newRow = await evaluate(`(() => {
  const a = [...document.querySelectorAll('a[href$="/edit"]')].find(a => a.textContent.includes(${JSON.stringify(STAMP)}));
  const tr = a.closest("tr");
  return {
    first: tr === document.querySelector("#posts-table tbody tr"),
    badge: tr.querySelector(".post-status").textContent.trim(),
    button: tr.querySelector(".toggle-button").textContent.trim(),
    date: tr.querySelector(".post-date").textContent.trim(),
    hasDelete: !!tr.querySelector('a[href*="/delete"], form[action*="/delete"]'),
  };
})()`);
console.log(`new row:             first=${newRow.first} badge=${newRow.badge} button="${newRow.button}" date=${newRow.date} delete-in-row=${newRow.hasDelete}`);
if (!newRow.first) fail("the new post is not newest-first on the list");
if (newRow.badge !== "draft") fail(`new post should be a draft, got "${newRow.badge}"`);
if (newRow.button !== "Publish") fail(`a draft row should offer Publish, got "${newRow.button}"`);
if (newRow.hasDelete) fail("the table has a delete control; deleting must go through the confirm page");

// Publish it with the row's one-click toggle.
await evaluate(`[...document.querySelectorAll('a[href$="/edit"]')].find(a => a.textContent.includes(${JSON.stringify(STAMP)})).closest("tr").querySelector(".toggle-button").click()`);
await waitFor("the list after publish", `location.pathname === "/admin" && location.search.includes("published=1")`);
await waitFor("the published row", `(() => {
  const a = [...document.querySelectorAll('a[href$="/edit"]')].find(a => a.textContent.includes(${JSON.stringify(STAMP)}));
  return a && a.closest("tr").querySelector(".post-status").textContent.trim() === "published";
})()`, WAIT_MS);
const pubRow = await evaluate(`(() => {
  const a = [...document.querySelectorAll('a[href$="/edit"]')].find(a => a.textContent.includes(${JSON.stringify(STAMP)}));
  return a.closest("tr").querySelector(".toggle-button").textContent.trim();
})()`);
console.log(`publish:             badge=published, button now "${pubRow}"`);
if (pubRow !== "Unpublish") fail(`a published row should offer Unpublish, got "${pubRow}"`);

// The toggle must not have touched anything but the flag: open the editor
// and read the body back.
await evaluate(`[...document.querySelectorAll('a[href$="/edit"]')].find(a => a.textContent.includes(${JSON.stringify(STAMP)})).click()`);
await waitFor("the created post's editor", `location.pathname.endsWith("/edit") && document.querySelector("#title")?.value === ${JSON.stringify(NEW_TITLE)}`);
const afterToggle = await evaluate(`({
  body: document.querySelector("#body").value,
  draft: document.querySelector("#draft").checked,
  hasDeleteLink: !!document.querySelector("a.editor-delete"),
})`);
if (afterToggle.body !== "Created by the browser check.\n\nSecond paragraph.\n") fail(`body changed by the toggle: ${JSON.stringify(afterToggle.body)}`);
if (afterToggle.draft) fail("the editor still shows the post as draft after publishing");
if (!afterToggle.hasDeleteLink) fail("the editor has no delete link");
console.log("after publish:       body intact, editor shows published, delete link present");

// Delete: through the confirm page, which names what it will remove.
await evaluate(`document.querySelector("a.editor-delete").click()`);
await waitFor("the delete confirm page", `location.pathname.endsWith("/delete") && !!document.querySelector("form.confirm-form")`);
const confirm = await evaluate(`({
  names: document.body.innerText.includes(${JSON.stringify(NEW_TITLE)}),
  file: document.body.innerText.includes(${JSON.stringify(NEW_FILENAME)}),
  irreversible: document.body.innerText.includes("cannot be undone"),
  button: document.querySelector("form.confirm-form button[type=submit]").textContent.trim(),
  shaLen: document.querySelector("form.confirm-form input[name=sha]").value.length,
})`);
console.log(`confirm page:         names=${confirm.names} file=${confirm.file} irreversible=${confirm.irreversible} button="${confirm.button}" sha=${confirm.shaLen}ch`);
if (!confirm.names || !confirm.file) fail("the confirm page does not name what it deletes");
if (!confirm.irreversible) fail("the confirm page does not say it is irreversible");
if (confirm.shaLen !== 40) fail("the confirm page carries no SHA");
if (confirm.button !== "Permanently delete") fail(`unexpected confirm button: ${confirm.button}`);

await evaluate(`document.querySelector("form.confirm-form button[type=submit]").click()`);
await waitFor("the list after delete", `location.pathname === "/admin" && location.search.includes("deleted=1")`);
await waitFor("the list reloaded", `document.querySelectorAll("#posts-table tbody tr").length >= ${ROWS_EXPECTED}`, WAIT_MS);
const gone = await evaluate(`!document.body.innerText.includes(${JSON.stringify(STAMP)})`);
const finalRows = await evaluate(`document.querySelectorAll("#posts-table tbody tr").length`);
console.log(`delete:               gone=${gone} rows=${finalRows}`);
if (!gone) fail("the deleted post is still on the list");
if (finalRows !== ROWS_EXPECTED) fail(`expected ${ROWS_EXPECTED} rows after delete, got ${finalRows}`);

if (consoleErrors.length) fail("the page raised console errors");
console.log("lifecycle: OK");
console.log("browser-check: OK");
// Close Chrome so the recipe's cleanup can remove the profile directory.
await send("Browser.close");
ws.close();

// --- helpers ---------------------------------------------------------------
async function waitFor(what, condition, timeoutMs = 10_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    if (await evaluate(condition)) return true;
    await sleep(250);
  }
  throw new Error(`timed out after ${timeoutMs / 1000}s waiting for ${what}`);
}
