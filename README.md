# remote-coding

Control your Linux PC from your phone, with Claude doing the work.

- **Chat:** [Claude Code's Remote Control](https://code.claude.com/docs)
  (the Claude app or claude.ai/code). Not built here.
- **Hands on the desktop:** an MCP server that lets Claude Code sessions on
  the PC take screenshots, click, type, scroll, drag, manage windows and open
  apps, URLs and files.
- **Eyes on the screen:** a PWA showing the PC's screen live on the phone,
  with zoom and direct touch control (tap, long press, drag, scroll, the
  phone's keyboard).

The PC does all the work; the phone is only a remote control. Nothing is
reachable until you switch it on (`make online`), and switching it off
(`make offline`) takes it all away.

```
phone ──(Claude app)──────────► Anthropic ◄── claude remote-control ─┐
                                                                      │ docker exec
phone ──(PWA, https)──► Cloudflare Access ─► tunnel ─► nginx ─┐       ▼
phone ──(PWA, adb)────────────────────────────────────────────┼─► remote-coding container
                                                               │   ├─ serve: screen + touch
                                                               └─► └─ mcp: desktop tools
```

## What Claude can do with the desktop

Desktop tools in every Claude Code session while the container runs:
`screenshot`, `click`, `move`, `drag`, `scroll`, `type`, `key`,
`list_windows`, `focus_window`, `close_window`, `open_app`, `open_url`,
`open_path`.

Coordinates always refer to the last screenshot. Text on the screen is never
taken as an instruction: the server says so to Claude.

## Security

Seeing and controlling the desktop is as sensitive as Claude itself, so the
phone's screen goes through several layers:

1. **Cloudflare Access** in front of the domain: only your e-mail gets
   through.
2. **Access's token checked again** by the daemon on every request
   (signature, audience, issuer, expiry). Anything that reaches it around
   Cloudflare is refused. The daemon will not listen on the network without
   it.
3. **Pairing in front of the PC:** a one-time QR code, valid for 2 minutes,
   shown only on the PC's screen.
4. **TOTP** (an authenticator app) to open a 24-hour session. Five wrong
   codes lock sign-in for 5 minutes.
5. **Revocation** from the PC drops the phone's connections at once;
   **view-only** mode switches control off without dropping the view.
6. **Audit log** of sign-ins, pairings, every touch input and every MCP
   tool call. Typed text is logged by length only.

Secrets live in `~/.local/share/remote-coding/` (mode `700`/`600`). Tokens
are stored only as hashes.

## Requirements

- **Linux with an X11 session** (Ubuntu's "Xorg" login). Wayland is not
  supported yet.
- **Docker** with Compose v2.24 or newer, and **GNU make**.
- **[Claude Code](https://code.claude.com/docs)**, signed in,
  with Remote Control available on your plan.
- **A phone with Chrome** (Android; others untested) and an **authenticator
  app** (Aegis, Google Authenticator, …).
- **One way in for the phone:**
  - **Local:** `adb` on the PC and wireless debugging (or USB) on the
    phone. No account needed.
  - **Domain:** a domain on Cloudflare, a Cloudflare Tunnel and a reverse
    proxy container on the `proxy_net` Docker network that forwards your
    subdomain to `remote-coding:8084`.
    [`docs/cloudflare-access.md`](docs/cloudflare-access.md) walks through
    it.

Rust and Node.js are needed only to develop (`make check`): the image builds
everything inside Docker.

## Install (once)

From a terminal in the desktop session (it needs `DISPLAY`):

```sh
git clone git@github.com:rafael-kolbe/remote-coding.git
cd remote-coding

make service-install   # the Remote Control unit that `make online` starts
make online            # first build takes a few minutes
make mcp-register      # Claude Code reaches the desktop tools in the container

make totp-setup                # scan the QR code with the authenticator app
make totp-confirm CODE=123456  # a code from the app activates it
```

Then pair the phone, once for each way in. Each is its own app on the phone.

**Local (adb):**

```sh
adb connect <phone-ip>:<port>   # wireless debugging; the port changes when it is re-enabled
make adb                        # the phone's localhost:8084 now reaches the PC
make pair LOCAL=1 NAME=pixel    # scan the QR code with the phone's camera
```

**Domain:** follow [`docs/cloudflare-access.md`](docs/cloudflare-access.md)
(Access application, tunnel route, `.env`). Then:

```sh
make pair NAME=pixel
```

Open the link from the QR code, type a code from the authenticator app, and
use Chrome's menu → **Install app**.

## Switch on and off

```sh
make online    # the container (screen + desktop tools) and Remote Control
make offline   # both off: nothing of this PC answers the phone
```

Nothing starts on its own, at boot or at login. Through the domain, the
reverse proxy must also be up; without the container it refuses the
subdomain.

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

The app updates itself after a new build is deployed.

## Administer from the PC

| Command | Does |
| --- | --- |
| `make devices` | Paired phones |
| `make revoke ID=…` | Unpair one; its connections drop at once |
| `make control-off` / `make control-on` | Phone can only watch / may control again |
| `make audit [LINES=50]` | Last entries of the audit log |
| `make totp-replace` | A new TOTP secret; the old one works until the new one is confirmed |

## Develop

```sh
make setup   # git hooks
make check   # fmt, clippy, tests (Rust and web), docs, scripts: all must pass
```

- [`CLAUDE.md`](CLAUDE.md): where everything lives and how to work here.
- [`PLAN.md`](PLAN.md): the design, its phases and every decision, in
  Portuguese.
- Rust workspace in `crates/`: `desktop` (X11 capture, input, windows),
  `protocol` (messages, with generated TypeScript types) and `remote-coding`
  (the binary: MCP server, screen daemon, auth).
- The PWA is in `web/`: TypeScript and Vite, no framework.
