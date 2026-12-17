# Reaching the PC through the domain: Cloudflare Access and the tunnel

The phone reaches the screen daemon two ways:

- **Through the domain**, from anywhere:
  `https://remote.shiraori-games.com` → Cloudflare Access → the tunnel →
  `nginx_proxy` → `remote-coding:8084` on the `proxy_net` Docker network.
- **Locally**, through adb:
  `http://localhost:8084` on the phone → `adb reverse` → `local.sock` in the
  data directory (`make adb`).

This guide sets up the first. Each layer is there because the one before it
can fail:

| Layer | Stops |
| --- | --- |
| **Access** (Cloudflare's edge) | Anyone who is not you. They never reach the tunnel. |
| **Access's token, checked again by the daemon** | Anything that reaches the daemon around Access: another container on `proxy_net`, a misrouted tunnel. Every request must carry `Cf-Access-Jwt-Assertion`, signed by your team's keys for this application, and not expired. |
| **Paired device + TOTP** | A stolen Access session. Pairing needs the PC's screen; signing in needs the authenticator app. |

Nothing here is a secret except your Access login. The audience tag only
names the application.

## 1. The route in the tunnel

Zero Trust → **Networks → Tunnels → shiraori → Routes → Add route**:

- Hostname: `remote.shiraori-games.com`
- Service: `http://nginx_proxy:80`, the same as every other site.

Cloudflare creates the DNS record. nginx already has the server block
(`my-server/nginx/conf.d/13-remote.conf`). After pulling it, run
`make reload` in `my-server` if the proxy is running.

**Order:** create the Access application (step 2) before you open the URL.
Between the two steps the route is up without Access in front. The daemon
still refuses every request without the token, so nothing leaks, but don't
leave it that way.

## 2. The Access application

Zero Trust → **Access → Applications → Add an application → Self-hosted**:

1. **Name:** `remote-coding`.
2. **Session duration:** `24 hours`. This matches the daemon's sessions: one
   Access login and one TOTP code a day.
3. **Public hostname:** subdomain `remote`, domain `shiraori-games.com`, no
   path. The whole site must be covered: the page, `/api/` and `/ws`.
4. **Policy:**
   - Name: `only me`
   - Action: `Allow`
   - Include: `Emails` → your e-mail address.

   Add nothing else: no "everyone", no e-mail domain.
5. **Login method:** One-time PIN (a code by e-mail) works with no setup.
   Google, if it is set up in Zero Trust, is quicker on the phone.
6. Save.

Then collect two values:

- **AUD tag:** the application's overview page → "Application Audience (AUD)
  Tag".
- **Team domain:** Zero Trust → **Settings**, where the team name and its
  domain `<team>.cloudflareaccess.com` are shown. It is also the address of
  the Access login page.

## 3. The daemon

```sh
cd remote-coding
cp .env.example .env
# fill in REMOTE_CODING_ACCESS_TEAM and REMOTE_CODING_ACCESS_AUD
make service-install   # once: the Remote Control unit
make online            # the container and Remote Control
docker logs remote-coding
cd .. && make up-d     # my-server's proxy: nginx and cloudflared
```

The log should show
`serving https://remote.shiraori-games.com (Cloudflare Access) on 0.0.0.0:8084`.
The daemon refuses to start if `REMOTE_CODING_LISTEN` is not loopback while
the two Access values are missing.

Nothing starts on its own, at boot or at login. `make offline` switches the
PC off for the phone; with the container down, nginx refuses the subdomain
even while the proxy keeps serving the other sites.

## 4. Check it

From the PC:

```sh
# Through Cloudflare, without logging in: a redirect to the Access login page.
curl -sI https://remote.shiraori-games.com | grep -i '^location'

# Around Cloudflare, from another container on proxy_net: refused by the daemon.
docker run --rm --network proxy_net curlimages/curl -s -o /dev/null -w '%{http_code}\n' \
  -H 'Host: remote.shiraori-games.com' http://remote-coding:8084/
# → 403
```

## 5. The phone

1. Open `https://remote.shiraori-games.com` in Chrome and log in to Access.
2. On the PC, run `make pair NAME=pixel` and scan the QR code with the
   phone's camera.
3. Type a code from the authenticator app.
4. Chrome menu → **Install app**.

This app is separate from the one installed at `http://localhost:8084`: each
origin has its own cookies, and each pairs once. Use `make pair LOCAL=1` for
the local one. In both apps, the ⋯ menu switches to the other way.

## When something fails

| Symptom | Likely cause |
| --- | --- |
| Cloudflare 502/1033 | The tunnel route points somewhere other than `http://nginx_proxy:80`, or the proxy is down (`make up-d` in `my-server`). |
| Connection closed with no page | The remote-coding container is down (`make online`): nginx refuses with 444. |
| `Cloudflare Access required` | The request reached the daemon without a valid token: the Access application does not cover the hostname, the AUD or team in `.env` is wrong, or the PC's clock is off by more than a minute. `docker logs remote-coding` gives the reason. |
| "Sem conexão com o PC" after a day | The Access session expired. Reopen the app; the page load goes through the Access login. |
| The app does not offer to install | The manifest is fetched with the Access cookie (`crossorigin="use-credentials"`). Log in to Access in Chrome first, then reload. |
