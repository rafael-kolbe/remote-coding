# remote-coding

Control your Linux PC from your phone, with Claude doing the work.

- **Chat, by text or voice:** in the same app as the screen, straight to
  [Claude Code](https://code.claude.com/docs) on the PC, in any folder you
  pick, continuing any of its conversations. Permission requests come to
  the phone, to allow or deny.
- **Hands on the desktop:** an MCP server that lets Claude Code sessions on
  the PC take screenshots, click, type, scroll, drag, manage windows and open
  apps, URLs and files.
- **Eyes on the screen:** an app (PWA) showing the PC's screen live on the
  phone, with zoom and direct touch control (tap, long press, drag, scroll,
  the phone's keyboard).

The PC does all the work; the phone is only a remote control. Nothing is
reachable until you switch it on (`make online`), and switching it off
(`make offline`) takes it all away. Claude Code's own
[Remote Control](https://code.claude.com/docs) (the Claude app) is optional:
`make remote-control-on`.

```
phone ──(app, adb: Wi-Fi or USB)──────────────────────────────┐
phone ──(app, https, optional)──► Cloudflare Access ─► tunnel ─┼─► remote-coding container
                                                               │   ├─ serve: screen, touch, chat
                                                               │   └─ mcp: desktop tools ◄─┐
                                                               ▼                           │
                                                chat service (PC) ─► claude ───────────────┘
                                                                       └─► Anthropic
```

## Install

You need:

- **Linux with an X11 session.** On Ubuntu and other GNOME systems, choose
  "Ubuntu on Xorg" (or "GNOME on Xorg") from the gear on the login screen.
  Wayland is not supported yet.
- **Docker** with Compose v2.24 or newer, usable by your user.
- **[Claude Code](https://code.claude.com/docs)**, signed in.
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
   installs the on/off services (the app's chat among them), gives
   Claude Code the desktop tools, sets up the authenticator app, connects
   the phone through adb (Wi-Fi or USB), and pairs and installs the app.
4. **Shows how to do any step by hand** when the automatic way fails (a phone
   brand's menus, a router that hides devices from each other), then checks
   the result and carries on.

It is safe to run again: whatever is already done is skipped.

## Use

```sh
make online    # the screen, the desktop tools, the app's chat, and the phone's watcher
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
| One finger | Pan the view, or drag on the PC (the hand / pointer button) |
| Double tap | Double click |

The toolbar's buttons, with [Lucide](https://lucide.dev) icons:

| Button | Does |
| --- | --- |
| Four arrows | Fit the whole screen again |
| Keyboard | The phone's keyboard types on the PC |
| esc / four squares | The Esc and Super keys |
| Speech bubble | The chat with Claude (below) |
| ⋯ | The menu: the Claude account, its usage and model, the voice engine, full screen, switch between local and domain, sign out |

Above the toolbar, a line says what Claude does on the PC as it happens
("Claude está colando 120 caracteres…"), and what it did last, so you need
not switch to the Claude app to know whether it is working. Lying the phone
down puts the toolbar in a column on the right, beside the screen.

The app updates itself after a new build is deployed.

### The chat

The speech bubble opens the chat beside the screen: the lower half with the phone
standing, the left side with it lying down, so you see what Claude does
while you talk to it.

- The folder button picks the folder, anywhere in your home (hidden
  folders left out); "Abrir chat aqui" starts Claude Code there.
- The chip beside the folder's name says how much Claude may do on its
  own, and a tap switches it in the open chat: **Ask** (asks before
  changing anything) or **Auto** (Claude Code's classifier allows what is
  safe and asks about the rest). A new chat starts with the last one's.
- The clock button lists the folder's conversations, newest first, including those
  started in a terminal or through Remote Control: tap one to continue it,
  with its last messages shown.
- The microphone dictates in Portuguese, by one of two engines, chosen in
  the ⋯ menu under "Voz do microfone":
  - **Whisper**, on the PC (the default once installed, `make whisper-install`):
    tap to record; a live waveform takes the box's place while you speak,
    with ✓ to transcribe and ✕ to throw the recording away; the text lands
    in the box to check. It runs on an NVIDIA card when there is one, else on the
    processor (slower, a smaller model). It hears English terms in
    Portuguese speech far better. Grey in the menu when not installed.
  - **Google**, Chrome's speech recognition (free, no key, nothing to
    install): the words appear as you speak. Tap again to stop.
- Claude's answer appears as it is written; a spinner turns while Claude
  works, and a tap on it stops it. Each permission
  request shows what Claude wants to do, with Permitir and Negar; one left
  unanswered is denied after 10 minutes. While the chat is hidden, the
  chat button blinks when a request waits.

The ⋯ menu also shows the Claude account the PC uses, its plan and how much
of it is used (the 5-hour and the weekly window, with when each starts
over; the refresh button reads it again, without spending any of it), and
the model the chat uses, from the list Claude Code itself offers: a change
applies at once to the open chat and to the next ones.
"Trocar conta do Claude" signs Claude Code in again: it opens the sign-in in
the PC's browser, so the browser must be on the other claude.ai account (or
give its email when asked); the open chat closes. The app's own sign-in does
not change.

Every phone signed in sees the same chat. In view-only mode
(`make control-off`) the chat is off too.

## Update

```sh
make update
```

Moves this clone to the latest release and puts back on what was on, with
the new version: the container (its ready-made image), the chat service,
the phone's watcher, the installed units. Remote Control, if you have it,
keeps running (the update may come from one of its sessions); if its unit
changed, `make update` says so, and `make offline` then `make online` picks
it up. Coming from 1.x, Remote Control stays switched on as it was, and the
app's chat is added: `make remote-control-off` if you no longer want it. Open Claude sessions lose the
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

## Privacy

### The chat

What you type or say in the chat goes to Anthropic, like any Claude Code
conversation (it is one, on your account). With Whisper the audio goes to
the PC and stays there (transcribed, then deleted); with Google, it goes
through Google. The audit log keeps
what was asked (open a folder, answer a request) and a message's length,
never its text.

### Screenshots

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
5. **Audit log** of sign-ins, pairings, every touch input, every chat
   command and every MCP tool call. Typed text and chat messages are logged
   by length only.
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
| `make whisper-install` | Whisper for the chat's microphone, on the PC (a Python environment in `~/.local/share/remote-coding-whisper`, ~1.5 GB with the model; more with an NVIDIA card) |
| `make remote-control-on [WORKDIR=…]` / `make remote-control-off` | Claude Code's Remote Control (the Claude app) as well, opening new sessions in `WORKDIR` / no longer |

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
- The install, the update, the phone's watcher and the chat service are in
  `scripts/` (`setup.py`, `update.py`, `phone.py`, `chat.py`), in Python
  without dependencies, tested with `unittest`.

## License

[MIT](LICENSE).
