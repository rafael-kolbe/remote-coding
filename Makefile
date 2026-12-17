# remote-coding — entry points for building, checking and setting up.
#
#   make check     everything that must pass before a change is done
#   make setup     once per clone: git hooks
#   make up/down   start/stop the container: the desktop tools exist only while it runs

SHELL := /bin/bash

# rustup installs cargo in ~/.cargo/bin; make sure recipes find it even from a
# shell that has not loaded ~/.cargo/env.
export PATH := $(HOME)/.cargo/bin:$(PATH)

.PHONY: help setup up down online offline mcp-register adb service-install service-uninstall service-status pair devices revoke control-on control-off totp-setup totp-replace totp-confirm audit web check check-rust check-web check-scripts check-skipped-tests test-x11 fmt docs stale-comments

help:
	@echo "  make setup           once per clone: use the git hooks in .githooks/"
	@echo "  make up              build and start the container: Claude Code sessions get the desktop tools"
	@echo "  make down            stop it: the desktop tools go away"
	@echo "  make mcp-register    once: tell Claude Code (user scope) to reach the tools in the container"
	@echo "  make totp-setup      once: the TOTP secret for the authenticator app (QR code)"
	@echo "  make totp-confirm CODE=123456   activate it with a code from the app"
	@echo "  make pair [NAME=pixel]   QR code that pairs one phone through the domain (2 minutes)"
	@echo "  make pair LOCAL=1    the same, through adb (http://localhost:8084 on the phone)"
	@echo "  make adb             point the phone's localhost:8084 at this PC (adb connected first)"
	@echo "  make online          switch on: the container and Claude Code's Remote Control"
	@echo "  make offline         switch off both: nothing of this PC answers the phone"
	@echo "  make service-install once: the Remote Control unit that make online starts"
	@echo "  make devices         paired phones; make revoke ID=<id> unpairs one and drops it"
	@echo "  make control-off     viewing only from the phone; make control-on to allow control"
	@echo "  make audit           the last entries of the audit log"
	@echo "  make check           everything that must pass before a change is done"
	@echo "  make web             build the PWA into web/dist (the container builds its own)"
	@echo "  make test-x11        read-only tests against the real X desktop in \$$DISPLAY"
	@echo "  make fmt             format the Rust code"
	@echo "  make docs            build and open the code documentation"
	@echo "  make stale-comments  comments whose code changed without them"
	@echo "                       (BASE=origin/main for a branch, STAGED=1 for the next commit)"

# The pre-commit hook prints the comments to review on every commit made by
# hand; Claude's commits get the same list from .claude/settings.json.
setup:
	git config core.hooksPath .githooks

# docker-compose.yml takes the host's display, X cookie and user from here:
# they belong to the desktop session, so run these from a terminal in it.
XAUTH := $(or $(XAUTHORITY),$(HOME)/.Xauthority)
COMPOSE := HOST_UID=$(shell id -u) HOST_GID=$(shell id -g) \
	XAUTH_DIR=$(patsubst %/,%,$(dir $(XAUTH))) XAUTH_FILE=$(notdir $(XAUTH)) \
	docker compose

# The data directory: pairings, sessions and secrets. Created private if
# missing; an existing one is left as it is (the daemon refuses one others
# can read, rather than this quietly fixing it).
DATA_DIR := $(HOME)/.local/share/remote-coding

# Rebuilds every time, so the container always runs the current code.
up:
	@[ -d "$(DATA_DIR)" ] || mkdir -m 700 "$(DATA_DIR)"
	@docker network inspect proxy_net >/dev/null 2>&1 || docker network create proxy_net >/dev/null
	$(COMPOSE) up -d --build

# The local way in: the phone's localhost:8084 becomes the daemon's socket
# in the data directory (the phone connected to adb first, wireless or USB).
adb:
	adb reverse tcp:8084 localfilesystem:$(DATA_DIR)/local.sock

# The switch, by hand only (decided with the user): `online` makes this PC
# reachable from the phone (the screen and the desktop tools in the
# container, Claude Code's Remote Control); `offline` takes both away. The
# domain also needs my-server's proxy, switched on and off on its own.
REMOTE_CONTROL := claude-remote-control.service
UNIT_DIR := $(HOME)/.config/systemd/user

online: up
	@[ -f "$(UNIT_DIR)/$(REMOTE_CONTROL)" ] || { echo "run make service-install once first"; exit 1; }
	systemctl --user start $(REMOTE_CONTROL)

offline:
	-systemctl --user stop $(REMOTE_CONTROL)
	$(COMPOSE) down

# The Remote Control unit, with `claude`'s path filled in. Installed, never
# enabled: only `make online` starts it.
service-install:
	@CLAUDE=$$(command -v claude) || { echo "claude is not on PATH"; exit 1; }; \
	mkdir -p "$(UNIT_DIR)"; \
	sed -e "s|@CLAUDE@|$$CLAUDE|g" "systemd/$(REMOTE_CONTROL)" > "$(UNIT_DIR)/$(REMOTE_CONTROL)"
	systemctl --user daemon-reload

service-uninstall:
	-systemctl --user stop $(REMOTE_CONTROL)
	cd "$(UNIT_DIR)" && rm -f $(REMOTE_CONTROL)
	systemctl --user daemon-reload

service-status:
	-systemctl --user --no-pager status $(REMOTE_CONTROL)

# Administration runs inside the container, against the running daemon.
# A terminal when there is one (so a QR code lines up), plain pipes otherwise.
EXEC := docker exec $(if $(shell [ -t 0 ] && echo tty),-it,-i) remote-coding remote-coding

pair:
	$(EXEC) pair --name "$(or $(NAME),phone)" $(if $(LOCAL),--local)

devices:
	$(EXEC) devices

revoke:
	@[ -n "$(ID)" ] || { echo "usage: make revoke ID=<id from make devices>"; exit 1; }
	$(EXEC) devices revoke "$(ID)"

control-on:
	$(EXEC) control on

control-off:
	$(EXEC) control off

totp-setup:
	$(EXEC) totp-setup

# A new secret; the current one keeps working until this one is confirmed.
totp-replace:
	$(EXEC) totp-setup --replace

totp-confirm:
	@[ -n "$(CODE)" ] || { echo "usage: make totp-confirm CODE=<6 digits from the app>"; exit 1; }
	$(EXEC) totp-confirm "$(CODE)"

audit:
	@tail -n $(or $(LINES),30) "$(DATA_DIR)/audit.jsonl"

down:
	$(COMPOSE) down

# Sessions started while the container is down show the server as failed and
# have no desktop tools; after `make up`, open a new session (or /mcp).
mcp-register:
	claude mcp add --scope user desktop -- docker exec -i remote-coding remote-coding mcp

# The stale-comment list is a warning, never a failure: many code changes keep
# their comment true. It is printed last so it is not lost in the output.
check: check-rust check-web check-scripts check-skipped-tests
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

# After check-rust on purpose: its tests regenerate web/src/protocol from the
# Rust types, so a changed message fails the type check here.
check-web: web/node_modules
	cd web && npm run typecheck && npm test --silent && npm run build

# The PWA, for running `remote-coding serve` outside the container.
web: web/node_modules
	cd web && npm run build

web/node_modules: web/package-lock.json
	cd web && npm ci --no-audit --no-fund
	@touch web/node_modules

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
