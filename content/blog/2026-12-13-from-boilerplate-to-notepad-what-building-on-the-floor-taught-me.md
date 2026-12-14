+++
title = "From Boilerplate to Notepad: What Building on the Floor Taught Me"
date = 2026-12-13
description = "A follow-up field report: two weeks of building rusty-notepad on raw Win32 in Rust, with an AI coding assistant doing the typing. What the airlock became instead of RefCell, why the D2D swap broke everything, the caret as the real boss fight, and the bugs the tests passed that I found by running the app."
categories = ["Field Notes"]
tags = ["rust", "windows", "win32", "gui", "direct2d", "directwrite"]
draft = false
aliases = ["/2026-12-13-from-boilerplate-to-notepad-what-building-on-the-floor-taught-me"]
+++

Two weeks ago I wrote [Win32 Is the Floor](@/blog/2026-11-29-win32-is-the-floor-notes-on-native-guis-in-rust.md): the report from sitting down underneath every GUI framework and building a window with nothing but the `windows` crate. It ended with a plan and two repos: a starter, and a Notepad to build on it.

This is what happened next. It turned into thirty commits, four releases, and a proper fight with a text caret, and along the way almost every design decision from that first post got tested against a real program. Some held. One got thrown out entirely. The architecture held up. Every bug I hit was where it met an API contract I hadn't read.

If the last post was "what the floor looks like," this one is "what it's like to actually build a house on it."

One thing up front, because it changes how the rest should be read. The code and this draft came out of working sessions with an AI coding assistant. I picked the direction, reviewed and tested what came back, and several of the bugs below are ones I found by running the app after its tests had passed. Where I write "I" about writing a test or typing a line of code, the assistant wrote it and I read it.

<!-- more -->

## The numbers, again, measured

I like starting with these because they're the honest part. Same table, new values:

| | Starter ([`win32-boilerplate`](https://github.com/crustyrustacean/win32-boilerplate)) | Flagship ([`rusty-notepad`](https://github.com/crustyrustacean/rusty-notepad)) |
|---|---|---|
| Release binary | ~120 KB | ~170 KB |
| Lines of Rust | ~530 | ~2,900 |
| Unit tests | 4 | 117 |
| Runtime (beyond system DLLs) | none | none |
| `unsafe` outside the floor | 0 | 0 |

The Notepad is a real editor now. It has a caret you can move and click, a selection, cut/copy/paste, a "paste clean" that strips smart quotes and CRLF, word wrap, scrolling, emoji that survive being typed, and a dirty flag that asks before you throw your work away. A hundred and seventeen tests run in about ten milliseconds with no window in sight. One hundred and seventy kilobytes, statically linked against system DLLs.

I keep coming back to that last column. Nothing in it needed a runtime, and I never opened a browser to debug it.

## The airlock, revised

The first post showed an airlock built on `Rc<RefCell<AppState>>`: let a reentrant borrow *panic loudly* rather than alias `&mut`. It was a defensible design and I described it as such. It never got built. What shipped is simpler and, I think, better.

The insight was that the `RefCell` is treating a symptom. The problem isn't "how do I detect two live borrows," it's "why is a borrow live across a message-pumping call at all?" So the rule became:

> **Owned data crosses every boundary.**

Every handler copies what it needs out of the state, the borrow ends at the semicolon, and only then does anything that could re-enter the window procedure run. The paint arm builds a `Frame`, an owned snapshot. The clipboard arm hands over a `String`. The state pointer is dereferenced in exactly one module, and never while a dialog is open.

The difference isn't just aesthetic. With `RefCell`, a mistake is a *panic at runtime*, in whatever code path happened to re-enter first. With the owned-data rule, a mistake is *a borrow that's still alive when you call the thing*, and the borrow checker points at the line. The hazard moved from "undefined behaviour" to "runtime panic" to "won't compile." I'll take the third one.

The enabler was a split I should have made in the starter from the beginning. The app layer, `app.rs`, is marked `#![forbid(unsafe_code)]` and cannot name a single Win32 type. Handlers take `&mut AppState` and return an `Effect`:

```rust
pub enum Effect {
    Changed,                  // state changed: retitle and repaint
    Nothing,
    CaretMoved,               // text unchanged: repaint only
    ConfirmDiscard,           // ask before quitting with unsaved work
    CopyToClipboard(String),  // put this on the clipboard
    About,
    Quit,
}
```

That's the *entire* vocabulary the app has for talking to the OS. One function in the floor turns effects into Win32 calls; nothing else does. The app never decides *how* to repaint, only *that* it should.

The test is simple and it's the reason 117 tests exist: because the app can't reach the OS, all of it runs under `cargo test` with no window. The caret's index arithmetic, the goal column, the scroll clamping, the paste-cleaning rules, the word-selection boundaries: the assistant wrote all of it test-first, and the tests ran in milliseconds while the app wasn't even running.

## The swap that broke everything

The first real lesson arrived when the renderer moved from GDI to Direct2D and DirectWrite. The previous post mentioned this as a next step: "GDI is fine for utility UI, painful beyond it." True, and the move itself was easy. The `windows` crate's COM support is good; the render target and text format are a couple of calls; `DrawText` takes UTF-16, which is what the app already had.

Then I ran it, and the app had broken in two ways that looked unrelated.

Help → About "didn't pop up." The X button seemed to need Ctrl-C to actually exit. I reported both. The assistant chased them for a while, then thought to *count messages*, and the window was repainting ninety times a second, forever.

The cause is one sentence, and it's the most Win32 thing in this whole post. `BeginPaint`/`EndPaint` validate the update region as a side effect; `BeginDraw`/`EndDraw` do not. GDI had been quietly telling Windows "this window is clean now" on every paint, and the D2D renderer never said it. So Windows, correctly, kept asking. The backlog of self-generated `WM_PAINT` starved the About dialog, and saturated the thread so teardown crawled.

The fix was one `ValidateRect` call. The lesson was bigger than that. An HWND app is never "pure D2D." The windowing floor is GDI-shaped, and its contracts still bind you even when you're drawing with a different API. Swapping the renderer swapped an *invisible* contract, not just the draw calls.

A second one surfaced in the same session, and it was a regression from an earlier cleanup. The assistant had moved the state cleanup from `WM_DESTROY` to `WM_NCDESTROY` (correct: the latter is the true last message) and *also* moved `PostQuitMessage` along with it, on the belief that `DefWindowProc` would handle quitting. It never does. Only the app posts `WM_QUIT`. The window vanished and the process sat there forever.

Both are in the README's bug list now, with the one-line lesson each. That list has become my favourite part of both repos.

## The bugs the tests didn't find

That pattern repeated once the caret existed, and this time the tests were the misleading part.

The assistant had reported the scroll behaviour as verified. Then I typed the alphabet, one letter per line, in a short window. The `z` was cut off at the bottom and the wheel couldn't reach it. The view had stopped following the caret while I typed, so I'd lost it somewhere down the page. And closing with the X button didn't ask about unsaved changes; only File → Exit did.

The fix for the first two made it worse in a new way. To keep the caret in view, it revealed the caret on every repaint, and a wheel scroll repaints. So each notch up lasted one frame before the view snapped back down to the caret at the end of the document. I couldn't get back to the `a` without resizing the window.

The rule that finally worked is narrower. Reveal the caret when the *caret* moves (typing, arrows, a click), not when the *view* moves (the wheel). The app remembers which caret index it saw at the last paint and only acts when that changes, so no handler has to remember to raise a flag.

Forty-four tests were passing when I found the first of these. Every one of them tested the scroll arithmetic in isolation, and none of them tested the path from a keystroke to the view. That gap is a real thing about unit tests, and it's the main reason I still run the app.

## The caret is the boss fight

I'd been calling the caret "where editing gets genuinely hard" since the roadmap was written. It is, and the reason is structural: once there's a caret, position infects everything.

Before the caret, text entry was `document.push(c)`. After it, every edit is three lines of index bookkeeping, and the index lives in three coordinate systems at once: UTF-8 *bytes* (the `String`), UTF-16 *code units* (DirectWrite), and *characters* (what the user thinks in, and what an emoji is one of). The only sane answer is to pick one, store that, and convert at the boundaries. I store a char index. Every conversion is one function, and that function has tests with emoji in it.

The fight had a shape I didn't expect. The *model* was easy; the *geometry* was the boss. Left, Right, Home and End are pure index math, written test-first in an afternoon. Up and Down are a different animal: "one line up, same column" needs to know where the *lines* are, and with word wrap on, visual lines and logical lines are different things. The app layer can't know that. Only the text layout does.

So this was the first time the "app decides, floor acts" rule needed a real conversation rather than a one-way effect. The answer is the **goal column**: remember the x you started from, ask the floor to hit-test "same x, one line up," and apply the index that comes back. The app holds `goal_x` as an opaque number and never learns what a DIP is. The floor owns every call to DirectWrite's `HitTestPoint` and `HitTestTextPosition`.

And this is where DirectWrite paid for the whole D2D swap. On GDI, click-to-place and Up/Down in wrapped text mean hand-rolling hit-testing and metrics math that's wrong in interesting ways. On DirectWrite they are *two method calls*. The text layout is queryable: a pixel goes in, a character index comes out; an index goes in, a rectangle comes out. A caret, a selection highlight, the word under the cursor: all of it rests on the same two primitives.

The fussy parts were exactly where I'd bet they'd be, and each was caught by a different safety net.

A unit test caught the UTF-16 to char index conversion. A live probe caught the goal column: the tests passed while the code was wrong, because they'd been written from the same mental model as the code. It was capturing "the column to remember" from where the caret *landed* instead of where it *started*, and only tracing x and y on every move showed column 6 becoming 2 and staying there. A compiler warning caught the third. The assistant added `WM_MOUSEWHEEL => {...}` without importing the constant, and an unimported name in a pattern is a *binding*, so that arm matched every message and quietly swallowed the rest of the window procedure. Rust's only hint was "unreachable pattern."

The middle one is the lesson I'd take from it. Tests written from the same mental model as the code confirm that model; they don't check it. Sometimes you have to look at what the app actually did.

## Paste clean: the feature with opinions

The clipboard itself was small. A selection is an *anchor* beside the caret, and "no selection" is just `anchor == caret`, so there's no second range to keep in sync. All movement goes through one `move_caret(to, extend)`, so no handler can forget to collapse or extend. Cut, copy and paste are three commands and two real Win32 calls, with a guard that closes the clipboard on every path.

The part I actually cared about was **Paste Clean** (Ctrl+Shift+V). The clipboard holds separate formats; a copy from Word or a browser arrives as plain `CF_UNICODETEXT` alongside rich text, and asking for only the plain one already drops the formatting. That's the whole of "paste without formatting," and every app's version of it is that one request.

Then a pure function, `clean_text`, does the opinionated part: CRLF and lone CR to LF, control characters stripped, zero-width and bidi-control characters gone, non-breaking spaces to real spaces, curly quotes to straight, trailing spaces trimmed, runs of three or more blank lines collapsed to two. Ordinary paste is untouched, so nothing is rewritten unless you ask.

It was written test-first, one test per rule, and *three of the expected outputs were wrong*. Not typos: the assistant had miscounted the blank-line rule twice, and assumed a trailing tab would be trimmed when the spec said "spaces." The red-green loop earned its keep by proving the *specification* wrong, not just the code. There's now a guard test that asserts already-clean text comes back byte-identical, which is the one that stops the function from getting over-eager.

## The honest limits

I'd rather write these down than have someone find them.

The renderer is O(document). Every paint rebuilds the whole text layout and redraws everything, including on every caret blink. Measured on synthetic documents, with paints triggered back to back:

| Lines | Time per frame |
|---|---|
| 60 | 10 ms |
| 150 | 14 ms |
| 300 | 29 ms |
| 600 (350 KB) | 61 ms |

Fine for a few hundred lines, heavy past that. The fix is in the renderer (reuse the layout until the text changes, draw only the visible lines), and I've deliberately deferred it: build the functionality first, then do a dedicated performance pass with something to measure. About 1.3 ms of each frame is the app's own code; the rest is inside DirectWrite and on the GPU. No `Cargo.toml` setting can touch that, which is also why the release profile was set to optimise for *size*: the binary got 18% smaller and frame time didn't move.

The selection highlight was only checked numerically: the assistant logged the rectangles the renderer was asked to fill and confirmed that Copy returns the right text, but it can't see the screen. Whether it looks right across a wrapped line is a thing to check by eye.

There's no scrollbar, no undo, and no IME handling. Word wrap is inherent, so there's nothing to scroll *sideways*; the wheel and the caret cover navigation; undo is the next real boss. The app is a genuine editor now, not yet a Notepad replacement.

## What I'd tell myself two weeks ago

Almost every bug that cost real time was an API whose contract the code had assumed. `EndDraw` doesn't validate. `DefWindowProc` doesn't quit. `HitTestTextRange` tells you how big a buffer it needs by failing on purpose. The `windows` crate hands you the signature and the docs hand you the behaviour, and the signature turns out to be the easy half. I'd ask, of any pattern that worked in a different context, what it was silently relying on.

The plan for the caret split it into "slices," each one a working app: the caret exists and renders, then click-to-place, then Up and Down. Each shipped before the next started. The plan's shape was right every time and its contents were wrong about the hard part every time. A plan is a direction, not a prediction.

The first post told people to grep the generated source when a crate feature was missing. There's a [tool for that](https://microsoft.github.io/windows-rs/features): type an API name, get the Cargo feature. That advice was out of date when it went up. The starter's README says so now.

I'd do GDI first again. The D2D swap took an afternoon *because* the window model didn't change: the paint cycle and update regions had already been learned with the simplest possible renderer, and that's what made the repaint storm a quick diagnosis. Visit the floor beneath your floor once; you don't have to live there.

And I'd keep running the app by hand, which is the one part of this that was mine. A test suite is a second reader that shares the author's assumptions. I didn't, so I was the one who noticed the `z` was cut off.

The summary from last time still holds, with one amendment. A GUI app is a state machine the OS pokes; its window is a pure function of its state; handlers mutate and mark dirty; paint redraws from state. Here's the amendment. The OS is full of invisible contracts, and the only way to see one is to break it. Keep a list.
