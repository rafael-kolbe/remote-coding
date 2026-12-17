# remote-coding — entry points for building, checking and setting up.
#
#   make check     everything that must pass before a change is done
#   make setup     once per clone: git hooks
#   make install   the binary in ~/.cargo/bin, where Claude Code starts it

SHELL := /bin/bash

# rustup installs cargo in ~/.cargo/bin; make sure recipes find it even from a
# shell that has not loaded ~/.cargo/env.
export PATH := $(HOME)/.cargo/bin:$(PATH)

.PHONY: help setup install check check-rust check-scripts check-skipped-tests test-x11 fmt docs stale-comments

help:
	@echo "  make setup           once per clone: use the git hooks in .githooks/"
	@echo "  make install         install remote-coding in ~/.cargo/bin (Claude Code runs it from there)"
	@echo "  make check           everything that must pass before a change is done"
	@echo "  make test-x11        read-only tests against the real X desktop in \$$DISPLAY"
	@echo "  make fmt             format the Rust code"
	@echo "  make docs            build and open the code documentation"
	@echo "  make stale-comments  comments whose code changed without them"
	@echo "                       (BASE=origin/main for a branch, STAGED=1 for the next commit)"

# The pre-commit hook prints the comments to review on every commit made by
# hand; Claude's commits get the same list from .claude/settings.json.
setup:
	git config core.hooksPath .githooks

# Claude Code starts `remote-coding mcp` by name (see CLAUDE.md, "Commands"),
# so the installed binary is what every session uses: reinstall after changes.
install:
	cargo install --path crates/remote-coding --locked

# The stale-comment list is a warning, never a failure: many code changes keep
# their comment true. It is printed last so it is not lost in the output.
check: check-rust check-scripts check-skipped-tests
	@./scripts/stale-comments.py
	@echo ""
	@echo "make check: all green."

# Clippy with --all-features also lints the code behind features: the fake
# desktop and the live X11 tests, which `cargo test` here does not build.
check-rust:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --all-features --locked -- -D warnings
	cargo test --workspace --locked --quiet
	cargo machete
	RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items --locked --quiet

# Not part of `check`: it needs a desktop session. Read-only (screen, windows,
# keymap; no input), so it is safe to run while working.
test-x11:
	cargo test -p desktop --features x11-tests --locked live_tests

check-scripts:
	python3 -m unittest discover -s scripts/tests -q

check-skipped-tests:
	./scripts/check-no-skipped-tests.sh

fmt:
	cargo fmt --all

docs:
	cargo doc --workspace --no-deps --document-private-items --open

stale-comments:
	@./scripts/stale-comments.py $(if $(STAGED),--staged) $(BASE)
