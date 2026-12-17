# CLAUDE.md

Control this PC from a phone, hybrid approach: chat with Claude goes through
Claude Code's Remote Control (not built here); this project gives Claude hands
on the desktop (an MCP server: screen, mouse, keyboard, windows) and shows the
screen on the phone (a PWA: live view, zoom, direct touch control). The PC does
everything; the phone is only a remote control.

- **Design and phases (in Portuguese):** `PLAN.md`. Source of truth; read the
  relevant section before implementing anything.
- **Why things are the way they are:** `PLAN.md`, "Decisões" (one row each).
  A decision that needs more than a row gets an ADR in `docs/decisions/`.
- **This file:** where things live and how to work here. Keep it current.

## Status

Phase 0 (foundation) and phase 1 (desktop MCP server: `remote-coding mcp`,
run inside the project's container) done. Next: phase 2 (live screen on the phone, localhost).

The hooks in `.claude/settings.json` run only when Claude Code is started in
this directory (`cd remote-coding && claude`), not from `my-server/`.

## Where things live

One place per concept. Before creating a file, type or function, search for an
existing one. When a concept is added or moved, update this table in the same
change. Rows marked *(phase N)* are planned and do not exist yet.

| Concept | Location |
| --- | --- |
| The binary and its CLI (subcommands arrive with their phases) | `crates/remote-coding/src/main.rs` |
| Desktop traits (`ScreenSource`, `InputSink`, `WindowManager`, `Launcher`) and the crate's `Error` | `crates/desktop/src/lib.rs`, `screen.rs`, `input.rs`, `windows.rs`, `launch.rs`, `error.rs` |
| Screen vs image coordinates (`Point`, `ImagePoint`, `ScaledView`) | `crates/desktop/src/geometry.rs` |
| Captured frames: scaling, PNG/JPEG encoding | `crates/desktop/src/frame.rs` |
| Gestures over `InputSink` (click, drag, scroll, key combination) | `crates/desktop/src/input.rs` |
| Key names and combinations, keysym of a character | `crates/desktop/src/keys.rs` |
| Installed applications (`.desktop` entries) and finding one by name | `crates/desktop/src/apps.rs` |
| X11 implementation (capture, XTest input, EWMH windows, keymap) | `crates/desktop/src/x11/` |
| Fake desktop for tests (feature `fake`) | `crates/desktop/src/fake.rs` |
| MCP server (desktop tools for Claude Code) and its tests | `crates/remote-coding/src/mcp/` (`mod.rs` tools, `params.rs` arguments, `tests.rs`) |
| The container (the on/off switch of remote control): image, mounts, host session access | `Dockerfile`, `docker-compose.yml`, `.dockerignore`; `make up` / `make down` |
| Wire protocol between daemon and PWA (messages, generated TS types) *(phase 2)* | `crates/protocol/` |
| Screen daemon (HTTP/WS, streaming, direct control) *(phase 2)* | `crates/remote-coding/src/serve/` |
| PWA (phone screen client) *(phase 2)* | `web/` |
| Auth (pairing, TOTP, device tokens, Access JWT, sessions, audit) *(phase 3)* | `crates/remote-coding/src/auth/` |
| Cloudflare Access setup guide *(phase 4)* | `docs/cloudflare-access.md` |
| Comments whose code changed without them | `scripts/stale-comments.py` |
| Comment review before Claude's commits (PreToolUse hook) | `scripts/claude-commit-comments.py` |
| Comment list on commits made by hand (git hook) | `.githooks/pre-commit` |
| `make check` before Claude stops (Stop hook) | `scripts/claude-stop-check.sh` |
| Claude Code hooks wiring | `.claude/settings.json` |
| Tests of the scripts (throwaway git repos) | `scripts/tests/` |
| Toolchain, lints, formatting | `rust-toolchain.toml`, `Cargo.toml` (`[workspace.lints]`), `clippy.toml`, `rustfmt.toml` |

## Commands

| Command | What it does |
| --- | --- |
| `make setup` | Once per clone: enables the git hooks in `.githooks/` |
| `make up` / `make down` | Build and start / stop the container: Claude Code sessions have the desktop tools only while it runs. Run from a terminal in the desktop session (it reads `DISPLAY`, `XAUTHORITY`) |
| `make mcp-register` | Once per machine: registers the MCP server (user scope) as `docker exec` into the container |
| `make test-x11` | Read-only tests against the real X desktop (screen, windows, keymap; no input) |
| `make check` | Everything that must pass before a change is done: fmt, clippy (warnings are errors), tests, unused deps, docs, script tests, no skipped tests; then lists comments to review |
| `make stale-comments` | Comments whose code changed while they did not (`STAGED=1`: the next commit; `BASE=origin/main`: a branch) |
| `make fmt` / `make docs` | Format the Rust code / build and open the docs |

## How to work here

English everywhere: code, comments, commit messages, docs. Exception:
`PLAN.md` (design conversation, in Portuguese).

### Rust

- Rust is the language because the compiler catches errors: lean on it. Model
  states with types (enums, newtypes), make invalid states unrepresentable,
  no `unwrap`/`expect` outside tests unless a comment proves it cannot fail.
- `unsafe` is forbidden (`#![forbid(unsafe_code)]`).
- Lints in `[workspace.lints]`: clippy `all` + `pedantic`, `missing_docs`. Fix
  the code; never `#[allow]` without a comment saying why the lint is wrong
  there.
- Every module starts with `//!` (what it is, why it exists); every public item
  has `///`. Link items with `` [`Name`] ``; broken links fail `make check`.

### Web

TypeScript strict + `noUncheckedIndexedAccess`. Protocol types are generated
from Rust (`ts-rs`), never written by hand.

### Comments

Comment and document everything, explaining **why**, never what, never history
("was X", "changed to Y"). History lives in git and `PLAN.md`, "Decisões".

A comment must stay true when its code changes. **On every commit**:

1. List the comments whose code changed in this commit while the comment did
   not (`make stale-comments STAGED=1`).
2. Review each one against the new code: fix it when it no longer tells the
   truth, leave it when it still does. Never let one pass unread.
3. Comments that changed along with their code are reviewed as part of the diff.

Claude's commits are held back until this is done: a PreToolUse hook
(`scripts/claude-commit-comments.py`) blocks the first `git commit` that has
comments to review and hands Claude the list; after the review, committing
again goes through (each warning blocks once; it comes back only if the
comment or its code changes again). With `git commit -a`, the review covers the
working tree instead of the index. Commits made by hand get the list printed by
the git `pre-commit` hook (`make setup`).

The check reads `.rs`, `.ts` and `.tsx` files. A comment block covers the line
below it and everything indented deeper; see the docstring of
`scripts/stale-comments.py` for the exact rules.

### Tests

Everything is tested. Rust unit tests live in the same file
(`#[cfg(test)] mod tests`); integration tests use fakes: a fake
`ScreenSource`/`InputSink` (screens of varied sizes, to catch coordinate
scaling bugs) and an in-process MCP client. No test in `make check` touches the
real desktop or the Claude account; tests that must (the X11 implementation)
sit behind a cargo feature (`x11-tests`) and their own `make` target
(`make test-x11`), run on purpose.
`#[ignore]` is not allowed (`make check` fails on it): a skipped test is dead or
hiding a failure.

Scripts are tested too (`scripts/tests/`, Python `unittest`), against
throwaway git repositories, never the real one.

### Security

This program lets a remote phone see and control the desktop, and gives Claude
mouse and keyboard. Every change to auth, sessions, tokens, permissions or
networking needs tests for the rejection paths, not only the happy path. Secrets live in
`~/.local/share/remote-coding/` (mode `600`), never in the repo or in logs.

### Commits

Commit or push only when asked. Before committing: `make check` green and the
stale-comment review above done.
