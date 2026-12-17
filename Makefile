# remote-coding — entry points for building, checking and setting up.
#
#   make check   everything that must pass before a change is done
#   make setup   once per clone: git hooks

SHELL := /bin/bash

# rustup installs cargo in ~/.cargo/bin; make sure recipes find it even from a
# shell that has not loaded ~/.cargo/env.
export PATH := $(HOME)/.cargo/bin:$(PATH)

.PHONY: help setup check check-rust check-scripts check-skipped-tests fmt docs stale-comments

help:
	@echo "  make setup           once per clone: use the git hooks in .githooks/"
	@echo "  make check           everything that must pass before a change is done"
	@echo "  make fmt             format the Rust code"
	@echo "  make docs            build and open the code documentation"
	@echo "  make stale-comments  comments whose code changed without them"
	@echo "                       (BASE=origin/main for a branch, STAGED=1 for the next commit)"

# The pre-commit hook prints the comments to review on every commit made by
# hand; Claude's commits get the same list from .claude/settings.json.
setup:
	git config core.hooksPath .githooks

# The stale-comment list is a warning, never a failure: many code changes keep
# their comment true. It is printed last so it is not lost in the output.
check: check-rust check-scripts check-skipped-tests
	@./scripts/stale-comments.py
	@echo ""
	@echo "make check: all green."

check-rust:
	cargo fmt --all --check
	cargo clippy --workspace --all-targets --locked -- -D warnings
	cargo test --workspace --locked --quiet
	cargo machete
	RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --document-private-items --locked --quiet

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
