# CLAUDE.md

Control this PC from a phone, hybrid approach: chat with Claude goes through
Claude Code's Remote Control (not built here); this project gives Claude hands
on the desktop (an MCP server: screen, mouse, keyboard, windows) and shows the
screen on the phone (a PWA: live view, zoom, direct touch control). The PC does
everything; the phone is only a remote control.

- **Design and phases (in Portuguese):** `PLAN.md`. Source of truth; read the
  relevant section before implementing anything.
- **Why things are the way they are:** `docs/decisions/` (one ADR per decision,
  starting in phase 0; the first ones come from `PLAN.md`, "Decisões").
- **This file:** where things live and how to work here. Keep it current.

## Status

Phase 0 (foundation) not started. Only `PLAN.md` and this file exist.

## Where things live

One place per concept. Before creating a file, type or function, search for an
existing one. When a concept is added or moved, update this table in the same
change. (Planned layout; fill in as code lands.)

| Concept | Location |
| --- | --- |
| Wire protocol between daemon and PWA (messages, generated TS types) | `crates/protocol/` |
| Screen capture and input (`ScreenSource`, `InputSink`, X11 impl, fakes) | `crates/desktop/` |
| The binary and its subcommands (`mcp`, `serve`, `pair`, `totp-setup`, `devices`, `stop`) | `crates/remote-coding/` |
| MCP server (desktop tools for Claude Code) | `crates/remote-coding/src/mcp/` |
| Screen daemon (HTTP/WS, streaming, direct control) | `crates/remote-coding/src/serve/` |
| Auth (pairing, TOTP, device tokens, Access JWT, sessions, audit) | `crates/remote-coding/src/auth/` |
| PWA (phone screen client) | `web/` |
| Stale-comment check and hooks | `scripts/` , `.claude/settings.json` |
| Cloudflare Access setup guide | `docs/cloudflare-access.md` (phase 4) |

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
("was X", "changed to Y"). History goes to `docs/decisions/`; the current design
to `PLAN.md`.

A comment must stay true when its code changes. **On every commit**:

1. List the comments whose code changed in this commit while the comment did
   not (`make stale-comments`, which runs `scripts/stale-comments.py --staged`).
2. Review each one against the new code: fix it when it no longer tells the
   truth, leave it when it still does. Never let one pass unread.
3. Comments that changed along with their code are reviewed as part of the diff.

A Claude Code hook (`.claude/settings.json`, PreToolUse on `git commit`) hands
the list to Claude before the commit goes through; a git `pre-commit` hook
prints it for commits made by hand.

### Tests

Everything is tested. Rust unit tests live in the same file
(`#[cfg(test)] mod tests`); integration tests use fakes: a fake `ScreenSource`/`InputSink`
(screens of varied sizes, to catch coordinate scaling bugs) and an in-process
MCP client. No test touches the real desktop or the Claude account unless marked
`#[ignore]` and run on purpose.

### Security

This program lets a remote phone see and control the desktop, and gives Claude
mouse and keyboard. Every change to auth, sessions, tokens, permissions or networking needs
tests for the rejection paths, not only the happy path. Secrets live in
`~/.local/share/remote-coding/` (mode `600`), never in the repo or in logs.

### Commits

Commit or push only when asked. Before committing: `make check` green and the
stale-comment review above done.
