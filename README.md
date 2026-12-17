# remote-coding

Control your Linux PC from your phone, with Claude doing the work.

- **Chat:** [Claude Code's Remote Control](https://code.claude.com/docs)
  (the Claude app or claude.ai/code). Not built here.
- **Hands on the desktop:** an MCP server that lets Claude Code sessions on
  the PC take screenshots, click, type, scroll, drag, manage windows and open
  apps, URLs and files.
- **Eyes on the screen:** an app (PWA) showing the PC's screen live on the
  phone, with zoom and direct touch control (tap, long press, drag, scroll,
  the phone's keyboard).

The PC does all the work; the phone is only a remote control. Nothing is
reachable until you switch it on (`make online`), and switching it off
(`make offline`) takes it all away.

```
phone ──(Claude app)──────────► Anthropic ◄── claude remote-control ─┐
                                                                      │ docker exec
phone ──(app, adb: Wi-Fi or USB)──────────────────────────────┐       ▼
phone ──(app, https, optional)──► Cloudflare Access ─► tunnel ─┼─► remote-coding container
                                                               │   ├─ serve: screen + touch
                                                               └─► └─ mcp: desktop tools
```

## Install

You need:

- **Linux with an X11 session.** On Ubuntu and other GNOME systems, choose
  "Ubuntu on Xorg" (or "GNOME on Xorg") from the gear on the login screen.
  Wayland is not supported yet.
- **Docker** with Compose v2.24 or newer, usable by your user.
- **[Claude Code](https://code.claude.com/docs)**, signed in, with Remote
  Control available on your plan.
- **An Android phone** with Chrome, for the local way (no account or domain
  needed). An iPhone works only through a domain: see
  [`docs/cloudflare-access.md`](docs/cloudflare-access.md).
- **An authenticator app** on the phone (Aegis, 2FAS, Google Authenticator).

Then, from a terminal inside the desktop session:

```sh
git clone https://github.com/rafael-kolbe/remote-coding.git
cd remote-coding
make install
```

`make install` guides you through it:

1. **Checks the system first, without changing anything,** and says how to
   fix whatever is missing.
2. **Asks before every change.** It can install `adb` with your package
   manager, on your yes. It never changes system permissions (the `docker`
   group, the session type): those it only explains.
3. **Sets things up:** downloads the ready-made image (no Rust or Node on
   your PC; it builds one only if none is published for your version),
   installs the on/off services
   (you choose the folder where the phone's Claude sessions open), gives
   Claude Code the desktop tools, sets up the authenticator app, connects
   the phone through adb (Wi-Fi or USB), and pairs and installs the app.
4. **Shows how to do any step by hand** when the automatic way fails (a phone
   brand's menus, a router that hides devices from each other), then checks
   the result and carries on.

It is safe to run again: whatever is already done is skipped.

## Use

```sh
make online    # the screen, the desktop tools, Remote Control, and the phone's watcher
make offline   # all off: nothing of this PC answers the phone
```

Nothing starts on its own, at boot or at login.

While online, a watcher keeps the phone connected through adb: when the
Wi-Fi changes, the router restarts or adb restarts, it finds the phone on
the network again by itself. If the phone stays missing for a minute, the
PC shows a notification and the app on the phone says what to check (same
Wi-Fi as the PC, wireless debugging on); it keeps trying and tells you when
the phone is back. `make phone` does one attempt by hand.

On the phone:

| Gesture | Does |
| --- | --- |
| Tap | Click |
| Long press | Right click |
| Two fingers: pinch / move together | Zoom / scroll on the PC |
| One finger | Pan the view, or drag on the PC (✋ / ➤ button) |
| Double tap | Fit the screen ↔ 100% |
| ⌨ | The phone's keyboard types on the PC |
| ⋯ | Switch between local and domain, sign out |

Above the toolbar, a line says what Claude does on the PC as it happens
("Claude está colando 120 caracteres…"), and what it did last, so you need
not switch to the Claude app to know whether it is working. Lying the phone
down puts the toolbar in a column on the right, beside the screen.

The app updates itself after a new build is deployed.

## Update

```sh
make update
```

Moves this clone to the latest release and puts back on what was on, with
the new version: the container (its ready-made image), the phone's watcher,
the installed units. Remote Control keeps running (the update may come from
one of its sessions); if its unit changed, `make update` says so, and
`make offline` then `make online` picks it up. Open Claude sessions lose the
desktop tools while the container restarts: `/mcp` reconnects them.

It changes nothing when the clone has files edited by hand, another branch
checked out, or commits the release does not have: it says what it found
and how to go on. `make online` tells you (in the terminal and as a desktop
notification) when a newer release is out; nothing updates on its own.

Clones from before 1.2.0 have no `make update` yet: `git pull`, then
`make offline` and `make online`, once.

## What Claude can do with the desktop

Desktop tools in every Claude Code session while the container runs:
`screenshot`, `click`, `move`, `drag`, `scroll`, `type`, `paste`, `key`,
`list_windows`, `focus_window`, `close_window`, `open_app`, `open_url`,
`open_path`.

`paste` puts text on the clipboard and pastes it in one piece: chat apps
such as Slack drop or reorder keys typed fast, and long text is quicker
this way. It replaces what the clipboard held.

Coordinates always refer to the last screenshot. Text on the screen is never
taken as an instruction: the server says so to Claude.

## Privacy: screenshots

- **They go to Anthropic.** To know where to click, Claude takes screenshots
  of your screen, and each one is sent to Anthropic with the conversation,
  like any tool result, with everything visible on the screen. Close or
  minimize what should not be seen before asking Claude to use the desktop.
  `make install` says this and asks you to accept it before giving Claude
  Code the desktop tools. Not accepting it, you can still install without
  them: Claude then never sees or touches your desktop (it keeps the
  terminal and files, as in any Claude Code session), and you use the
  screen through the app by hand. `make mcp-register` turns them on later.
- **They stay on your disk.** Claude Code saves every screenshot next to the
  session's transcript, in
  `~/.claude/projects/<folder>/<session>/tool-results/mcp-desktop-blob-*.png`,
  a few hundred KB each, and nothing deletes them. `make install` offers
  `make cleanup-install`: an hourly job that deletes those screenshots once
  they are 24 hours old, and nothing else (`make cleanup-uninstall` removes
  it).

## Security

Seeing and controlling the desktop is as sensitive as Claude itself:

1. **The local way** is reachable only by a phone paired with this PC
   through adb (Android's own pairing, by code or by cable).
2. **Pairing in front of the PC:** a one-time QR code, valid for 2 minutes,
   shown only on the PC's screen.
3. **TOTP** (an authenticator app) to open a 24-hour session. Five wrong
   codes lock sign-in for 5 minutes.
4. **Revocation** from the PC drops the phone's connections at once;
   **view-only** mode switches control off without dropping the view.
5. **Audit log** of sign-ins, pairings, every touch input and every MCP
   tool call. Typed text is logged by length only.
6. **The domain, if you add it:** Cloudflare Access lets only your e-mail
   through, and the daemon checks Access's token again on every request.

Secrets live in `~/.local/share/remote-coding/` (mode `700`/`600`). Tokens
are stored only as hashes.

## Administer from the PC

| Command | Does |
| --- | --- |
| `make devices` | Paired phones |
| `make revoke ID=…` | Unpair one; its connections drop at once |
| `make control-off` / `make control-on` | Phone can only watch / may control again |
| `make pair LOCAL=1 NAME=…` | Pair another phone through adb (`make pair` through the domain) |
| `make audit [LINES=50]` | Last entries of the audit log |
| `make totp-replace` | A new TOTP secret; the old one works until the new one is confirmed |
| `make service-install WORKDIR=…` | Change the folder where the phone's Claude sessions open |

## Develop

```sh
make setup   # git hooks
make check   # fmt, clippy, tests (Rust, web, scripts), docs: all must pass
```

Rust and Node.js are needed only to develop. `make up` uses the release's
ready-made image by default; put `BUILD=1` in a `local.mk` file (not in
git) to build the current code instead, every time. Pushing a tag `vX.Y.Z`
that matches `crates/remote-coding/Cargo.toml` publishes the image for
x86-64 (`.github/workflows/image.yml`); other architectures build it locally.

- [`CLAUDE.md`](CLAUDE.md): where everything lives and how to work here.
- [`PLAN.md`](PLAN.md): the design, its phases and every decision, in
  Portuguese.
- Rust workspace in `crates/`: `desktop` (X11 capture, input, windows),
  `protocol` (messages, with generated TypeScript types) and `remote-coding`
  (the binary: MCP server, screen daemon, auth).
- The PWA is in `web/`: TypeScript and Vite, no framework.
- The install and the phone's watcher are in `scripts/` (`setup.py`,
  `phone.py`), in Python, tested with `unittest`.

## License

[MIT](LICENSE).
