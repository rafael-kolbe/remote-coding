# remote-coding — entry points for building, checking and setting up.
#
#   make check     everything that must pass before a change is done
#   make setup     once per clone: git hooks
#   make up/down   start/stop the container: the desktop tools exist only while it runs

SHELL := /bin/bash

# This machine's own settings, not in git: BUILD=1 for development (`make up`
# then builds the current code instead of using the release's image).
-include local.mk

# rustup installs cargo in ~/.cargo/bin; make sure recipes find it even from a
# shell that has not loaded ~/.cargo/env.
export PATH := $(HOME)/.cargo/bin:$(PATH)

.PHONY: help install update phone cleanup-install cleanup-uninstall setup up down online offline mcp-register adb service-install service-uninstall service-status remote-control-install remote-control-on remote-control-off whisper-install pair devices revoke control-on control-off totp-setup totp-replace totp-confirm audit web check check-rust check-web check-scripts check-skipped-tests test-x11 fmt docs stale-comments

help:
	@echo "  make install         guided install: checks this PC, asks before each change, pairs the phone"
	@echo "  make update          move to the latest release and put back on what was on"
	@echo "  make setup           once per clone: use the git hooks in .githooks/"
	@echo "  make up              build and start the container: Claude Code sessions get the desktop tools"
	@echo "  make down            stop it: the desktop tools go away"
	@echo "  make mcp-register    once: tell Claude Code (user scope) to reach the tools in the container"
	@echo "  make totp-setup      once: the TOTP secret for the authenticator app (QR code)"
	@echo "  make totp-confirm CODE=123456   activate it with a code from the app"
	@echo "  make pair [NAME=pixel]   QR code that pairs one phone through the domain (2 minutes)"
	@echo "  make pair LOCAL=1    the same, through adb (http://localhost:8084 on the phone)"
	@echo "  make phone           find the phone (adb) and point its localhost:8084 at this PC"
	@echo "  make online          switch on: the container (screen, desktop tools) and the app's chat"
	@echo "  make offline         switch it all off: nothing of this PC answers the phone"
	@echo "  make service-install once: the units make online starts (the chat, the phone's watcher)"
	@echo "  make remote-control-on [WORKDIR=~/Projetos]   optional: Claude Code's Remote Control too"
	@echo "  make remote-control-off                       no Remote Control from now on"
	@echo "  make cleanup-install delete the desktop tools' screenshots older than 24 h, hourly"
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

# The guided install for a new machine, safe to run again: it checks the
# system first, changes nothing without asking, and ends with the phone paired.
install:
	@python3 scripts/setup.py

# To the latest release (a vX.Y.Z tag), never past it: what was on comes back
# on with the new version (scripts/update.py). Stops, changing nothing, on a
# clone edited by hand.
update:
	@python3 scripts/update.py

# The pre-commit hook prints the comments to review on every commit made by
# hand; Claude's commits get the same list from .claude/settings.json.
setup:
	git config core.hooksPath .githooks

# docker-compose.yml takes the host's display, X cookie and user from here:
# they belong to the desktop session, so run these from a terminal in it.
XAUTH := $(or $(XAUTHORITY),$(HOME)/.Xauthority)

# Application folders some systems lack (no flatpak, no snap): the container
# gets an empty directory in their place, so Docker never creates them on
# the host as root.
NONE_DIR := $(HOME)/.cache/remote-coding/none
or_none = $(if $(wildcard $(1)),$(1),$(NONE_DIR))

# The domain's way in exists only with .env (docs/cloudflare-access.md);
# without it, only adb, and no proxy network.
DOMAIN := $(wildcard .env)
COMPOSE_FILES := -f docker-compose.yml $(if $(DOMAIN),-f docker-compose.domain.yml)

COMPOSE := HOST_UID=$(shell id -u) HOST_GID=$(shell id -g) \
	XAUTH_DIR=$(patsubst %/,%,$(dir $(XAUTH))) XAUTH_FILE=$(notdir $(XAUTH)) \
	FLATPAK_USER_DIR=$(call or_none,$(HOME)/.local/share/flatpak) \
	SNAP_DESKTOP_DIR=$(call or_none,/var/lib/snapd/desktop) \
	USER_APPS_DIR=$(call or_none,$(HOME)/.local/share/applications) \
	docker compose $(COMPOSE_FILES)

# The data directory: pairings, sessions and secrets. Created private if
# missing; an existing one is left as it is (the daemon refuses one others
# can read, rather than this quietly fixing it).
DATA_DIR := $(HOME)/.local/share/remote-coding

# The image: by default the ready-made one of the checked-out version
# (.github/workflows/image.yml publishes one per release), downloaded once,
# since a version's image never changes. BUILD=1 builds the current code here
# every time instead (for development: put it in local.mk). With no image
# published for this version, or no network, it builds here too.
VERSION := $(shell sed -n 's/^version = "\(.*\)"/\1/p' crates/remote-coding/Cargo.toml | head -n 1)
IMAGE_REPO ?= ghcr.io/rafael-kolbe/remote-coding
RELEASE_IMAGE := $(IMAGE_REPO):$(VERSION)
LOCAL_IMAGE := remote-coding:local

up:
	@[ -d "$(DATA_DIR)" ] || mkdir -p -m 700 "$(DATA_DIR)"
	@mkdir -p "$(NONE_DIR)"
	$(if $(DOMAIN),@docker network inspect proxy_net >/dev/null 2>&1 || docker network create proxy_net >/dev/null)
ifeq ($(BUILD),)
	@if docker image inspect $(RELEASE_IMAGE) >/dev/null 2>&1 || docker pull $(RELEASE_IMAGE); then \
		REMOTE_CODING_IMAGE=$(RELEASE_IMAGE) $(COMPOSE) up -d --no-build; \
	else \
		echo "No ready-made image for $(VERSION): building it here (a few minutes)."; \
		REMOTE_CODING_IMAGE=$(LOCAL_IMAGE) $(COMPOSE) up -d --build; \
	fi
else
	REMOTE_CODING_IMAGE=$(LOCAL_IMAGE) $(COMPOSE) up -d --build
endif

# The local way in: the phone's localhost:8084 becomes the daemon's socket
# in the data directory. Finds a paired phone on the network (wireless
# debugging) when adb has none; while online, the watcher does it on its own.
phone:
	@python3 scripts/phone.py connect

adb: phone

# The switch, by hand only (decided with the user): `online` makes this PC
# reachable from the phone (the screen and the desktop tools in the
# container, the app's chat service, and Claude Code's Remote Control for
# whoever switched it on with `make remote-control-on`); `offline` takes it
# all away. The domain, when set up, also needs its reverse proxy, switched
# on its own. `online` also says when a newer release is out (only says:
# `make update`).
REMOTE_CONTROL := claude-remote-control.service
# Keeps the phone connected through adb while online (scripts/phone.py).
PHONE_WATCH := remote-coding-phone.service
# Claude Code for the chat in the phone's app (scripts/chat.py).
CHAT := remote-coding-chat.service
UNIT_DIR := $(HOME)/.config/systemd/user

online: up
	@[ -f "$(UNIT_DIR)/$(CHAT)" ] || { echo "run make service-install once first"; exit 1; }
	systemctl --user start $(CHAT)
	@if [ -f "$(UNIT_DIR)/$(REMOTE_CONTROL)" ]; then systemctl --user start $(REMOTE_CONTROL); fi
	@if [ -f "$(UNIT_DIR)/$(PHONE_WATCH)" ]; then systemctl --user start $(PHONE_WATCH); fi
	@-python3 scripts/update.py check --notify

offline:
	-systemctl --user stop $(PHONE_WATCH) $(CHAT) $(REMOTE_CONTROL)
	$(COMPOSE) down

# The units, with paths filled in. Installed, never enabled: only
# `make online` starts them. The phone's watcher only when adb is installed.
service-install:
	@CLAUDE=$$(command -v claude) || { echo "claude is not on PATH"; exit 1; }; \
	mkdir -p "$(UNIT_DIR)"; \
	sed -e "s|@PYTHON@|$$(command -v python3)|g" -e "s|@CLAUDE@|$$CLAUDE|g" \
		-e "s|@SCRIPT@|$(CURDIR)/scripts/chat.py|g" \
		"systemd/$(CHAT)" > "$(UNIT_DIR)/$(CHAT)"; \
	if ADB=$$(command -v adb); then \
		sed -e "s|@PYTHON@|$$(command -v python3)|g" -e "s|@ADB@|$$ADB|g" \
			-e "s|@SCRIPT@|$(CURDIR)/scripts/phone.py|g" \
			"systemd/$(PHONE_WATCH)" > "$(UNIT_DIR)/$(PHONE_WATCH)"; \
	fi
	systemctl --user daemon-reload

# Optional: Claude Code's Remote Control, to chat from the Claude app as
# well. Its unit, once installed, is what makes `make online` start it;
# WORKDIR is where it opens new sessions.
WORKDIR ?= $(HOME)
remote-control-install:
	@CLAUDE=$$(command -v claude) || { echo "claude is not on PATH"; exit 1; }; \
	WORKDIR=$$(realpath -e "$(WORKDIR)") || { echo "WORKDIR $(WORKDIR) does not exist"; exit 1; }; \
	mkdir -p "$(UNIT_DIR)"; \
	sed -e "s|@CLAUDE@|$$CLAUDE|g" -e "s|@WORKDIR@|$$WORKDIR|g" \
		"systemd/$(REMOTE_CONTROL)" > "$(UNIT_DIR)/$(REMOTE_CONTROL)"
	systemctl --user daemon-reload

remote-control-on: remote-control-install
	systemctl --user start $(REMOTE_CONTROL)

remote-control-off:
	-systemctl --user stop $(REMOTE_CONTROL)
	cd "$(UNIT_DIR)" && rm -f $(REMOTE_CONTROL)
	systemctl --user daemon-reload

# Optional: Whisper on this PC for the chat's microphone (the audio stays
# here), in its own Python environment, with the NVIDIA libraries when the
# PC has a card. Then fetches the model, so the first sentence does not wait
# for it. Safe to run again (it updates).
WHISPER_ENV := $(HOME)/.local/share/remote-coding-whisper
whisper-install:
	python3 -m venv "$(WHISPER_ENV)"
	@# PyAV 17 dropped an argument faster-whisper 1.2 still passes when it decodes audio.
	"$(WHISPER_ENV)/bin/pip" install --quiet --upgrade pip faster-whisper "av<17"
	@if nvidia-smi >/dev/null 2>&1; then \
		echo "NVIDIA card found: its libraries too"; \
		"$(WHISPER_ENV)/bin/pip" install --quiet nvidia-cublas-cu12 "nvidia-cudnn-cu12==9.*"; \
	fi
	"$(WHISPER_ENV)/bin/python" scripts/whisper_worker.py download

service-uninstall:
	-systemctl --user stop $(PHONE_WATCH) $(CHAT) $(REMOTE_CONTROL)
	cd "$(UNIT_DIR)" && rm -f $(REMOTE_CONTROL) $(CHAT) $(PHONE_WATCH)
	systemctl --user daemon-reload

# The hourly deletion of the desktop tools' screenshots older than 24 hours,
# which Claude Code keeps on disk (systemd/claude-screenshot-cleanup.*).
# Enabled, unlike the on/off units: it only deletes old files.
CLEANUP := claude-screenshot-cleanup
cleanup-install:
	mkdir -p "$(UNIT_DIR)"
	cp systemd/$(CLEANUP).service systemd/$(CLEANUP).timer "$(UNIT_DIR)/"
	systemctl --user daemon-reload
	systemctl --user enable --now $(CLEANUP).timer

cleanup-uninstall:
	-systemctl --user disable --now $(CLEANUP).timer
	cd "$(UNIT_DIR)" && rm -f $(CLEANUP).service $(CLEANUP).timer
	systemctl --user daemon-reload

service-status:
	-systemctl --user --no-pager status $(REMOTE_CONTROL) $(CHAT) $(PHONE_WATCH)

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
