# Reaching the PC from anywhere: a domain, Cloudflare Access and a tunnel

Optional. Every install has the local way, which needs no account:

- **Locally**, through adb (Android only):
  `http://localhost:8084` on the phone → `adb reverse` → `local.sock` in the
  data directory. `make install` sets it up; while online, the phone's
  watcher keeps it connected.

This guide adds the second way, for using the phone away from home, and the
only way for an iPhone:

- **Through a domain**, from anywhere:
  `https://remote.example.com` → Cloudflare Access → a Cloudflare Tunnel →
  `remote-coding:8084` on the `proxy_net` Docker network.

You need a domain whose DNS is on Cloudflare (the free plan is enough) and a
Zero Trust account (free up to 50 users). Below, `remote.example.com` stands
for the subdomain you choose.

Each layer is there because the one before it can fail:

| Layer | Stops |
| --- | --- |
| **Access** (Cloudflare's edge) | Anyone who is not you. They never reach the tunnel. |
| **Access's token, checked again by the daemon** | Anything that reaches the daemon around Access: another container on `proxy_net`, a misrouted tunnel. Every request must carry `Cf-Access-Jwt-Assertion`, signed by your team's keys for this application, and not expired. |
| **Paired device + TOTP** | A stolen Access session. Pairing needs the PC's screen; signing in needs the authenticator app. |

Nothing here is a secret except your Access login and the tunnel's token.
The audience tag only names the application.

**Order:** create the Access application (step 2) before you open the URL.
Between the steps the route is up without Access in front. The daemon still
refuses every request without the token, so nothing leaks, but don't leave
it that way.

## 1. The tunnel

Zero Trust → **Networks → Tunnels → Create a tunnel → Cloudflared**. Name it,
then pick **Docker** and copy the token from the command shown.

Run the connector on the `proxy_net` network, where it reaches the
remote-coding container by name:

```sh
docker network inspect proxy_net >/dev/null 2>&1 || docker network create proxy_net
docker run -d --name cloudflared --restart unless-stopped --network proxy_net \
  cloudflare/cloudflared:latest tunnel --no-autoupdate run --token <TOKEN>
```

Then the tunnel's **Public hostname** (or **Routes → Add route**):

- Hostname: subdomain `remote`, your domain.
- Service: `http://remote-coding:8084`.

Cloudflare creates the DNS record. The connector keeps the Host header the
phone sent, which the daemon checks against `REMOTE_CODING_PUBLIC_URL`.

Already running a reverse proxy for other sites on `proxy_net` (nginx,
Caddy, Traefik)? Point the route at it instead and have it forward your
subdomain to `http://remote-coding:8084`, keeping the Host header, with
WebSocket upgrades on `/ws` and no timeout shorter than a minute.

## 2. The Access application

Zero Trust → **Access → Applications → Add an application → Self-hosted**:

1. **Name:** `remote-coding`.
2. **Session duration:** `24 hours`. This matches the daemon's sessions: one
   Access login and one TOTP code a day.
3. **Public hostname:** the same subdomain and domain as the tunnel route, no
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
# fill in REMOTE_CODING_PUBLIC_URL, REMOTE_CODING_ACCESS_TEAM and REMOTE_CODING_ACCESS_AUD
make online
docker logs remote-coding
```

With `.env` in place, `make up` and `make online` also put the container on
`proxy_net` (`docker-compose.domain.yml`). The log should show
`serving https://remote.example.com (Cloudflare Access) on 0.0.0.0:8084`.
The daemon refuses to start if `REMOTE_CODING_LISTEN` is not loopback while
the two Access values are missing.

Nothing starts on its own, at boot or at login. `make offline` switches the
PC off for the phone: with the container down, the tunnel has nothing to
reach.

## 4. Check it

From the PC:

```sh
# Through Cloudflare, without logging in: a redirect to the Access login page.
curl -sI https://remote.example.com | grep -i '^location'

# Around Cloudflare, from another container on proxy_net: refused by the daemon.
docker run --rm --network proxy_net curlimages/curl -s -o /dev/null -w '%{http_code}\n' \
  -H 'Host: remote.example.com' http://remote-coding:8084/
# → 403
```

## 5. The phone

1. Open `https://remote.example.com` in the browser (Chrome on Android,
   Safari on iPhone) and log in to Access.
2. On the PC, run `make pair NAME=phone` and scan the QR code with the
   phone's camera.
3. Type a code from the authenticator app.
4. Install the app: Chrome menu ⋮ → **Install app**; on iPhone, Safari's
   Share button → **Add to Home Screen**.

On Android this app is separate from the one installed at
`http://localhost:8084`: each origin has its own cookies, and each pairs
once (`make pair LOCAL=1` for the local one). In both apps, the ⋯ menu
switches to the other way.

## When something fails

| Symptom | Likely cause |
| --- | --- |
| Cloudflare 502/1033 | The connector is down (`docker ps --filter name=cloudflared`), it is not on `proxy_net`, or the route's service is not `http://remote-coding:8084`. |
| Cloudflare 502 while the connector runs | The remote-coding container is down (`make online`). |
| `Cloudflare Access required` | The request reached the daemon without a valid token: the Access application does not cover the hostname, the AUD or team in `.env` is wrong, or the PC's clock is off by more than a minute. `docker logs remote-coding` gives the reason. |
| "Sem conexão com o PC" after a day | The Access session expired. Reopen the app; the page load goes through the Access login. |
| The app does not offer to install | The manifest is fetched with the Access cookie (`crossorigin="use-credentials"`). Log in to Access in the browser first, then reload. |
