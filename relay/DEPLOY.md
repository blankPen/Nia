# Deploying the relay

The relay is one Node process and one SQLite file. It carries pairing and the
sync rooms; it stores ciphertext and public keys only, never a private key or a
group key (`README.md` has the API).

## What you need

- **Node ≥ 22.18** (native TypeScript type stripping and `node:sqlite`).
  Debian/Ubuntu's `nodejs` package is often too old; NodeSource or nvm is the
  reliable way to get a current one.
- A host every device can reach — a VPS, a home server, or the same machine as
  the desktop app while you try it.
- For devices that are not on the same machine: a **domain name and TLS**. The
  client turns `https://…` into `wss://…` for sockets, and devices authenticate
  with a signed JWT in the `Authorization` header (or `?token=` on sockets), so
  plain HTTP over the internet would leak the pairing code and the token.
  Terminate TLS at a reverse proxy and keep the relay itself on loopback.
  Plain HTTP is still *accepted* — the address is the deployment's own to
  choose — but the engine logs a warning and the desktop app marks the
  address; see "If the relay has no TLS" below.

## Quick start (one machine)

From npm — this is the short path:

```sh
npm i -g nia-relay            # no dependencies; Node ≥ 22.18
nia-relay                     # [relay] listening on http://0.0.0.0:27641
nia-relay --help
```

`nia-relay` defaults to `~/.nia/relay.sqlite`; `--host`, `--port`,
`--data-dir`, and `--db` override that, and the old `NIA_RELAY_*` variables
still work. It binds every interface (`0.0.0.0:27641`) unless told otherwise —
behind a TLS proxy, pass `--host 127.0.0.1` so only the proxy can reach it.
Without installing: `npx nia-relay`.

From a checkout (development, or if you prefer sources):

```sh
cd relay
npm test                 # no dependencies to install
npm start                # db ./nia-relay.sqlite
```

Then point the app at it (the default already is that address):

```sh
NIA_RELAY_URL=http://127.0.0.1:27641 nia        # CLI / headless
NIA_RELAY_URL=http://127.0.0.1:27641 nia-zgx    # desktop app
```

The match code is generated **on the device**, never by the relay: open
Settings → Devices on one device, show its six-digit code, and type it on the
other. There is no approval step — the code is the permission. Both devices
must use the same relay URL.

## Run it at boot (one command)

For a relay that serves your own devices, the service manager can be left to
the CLI — it writes the unit, enables it and starts it, no `launchctl` or
`systemctl` by hand:

```sh
nia-relay daemon install      # macOS: a LaunchAgent; Linux: a systemd user unit
nia-relay daemon status       # is it running?
nia-relay daemon restart      # reload it after a change
nia-relay daemon uninstall    # stop it and remove the unit
nia-relay daemon start | stop
```

macOS gets a LaunchAgent in `~/Library/LaunchAgents`; Linux a systemd **user**
unit in `~/.config/systemd/user`. Neither needs root: the relay runs as you,
in your own home, with the default database at `~/.nia/relay.sqlite`. It starts
with your login session and relaunches itself after a crash. On Linux, add
`loginctl enable-linger $USER` to have it start at boot without anyone logged
in (the usual VPS case).

The service runs with the host, port and database you pass — the defaults
above — and carries the other `NIA_RELAY_*` variables you have set into it
(the pepper, `NIA_RELAY_TRUST_PROXY`, the metrics token). That is worth
knowing: **`NIA_RELAY_PEPPER` set in your shell at install time is baked into
the unit**, and the service keeps using it after the shell is gone.

The production layout below (a root-owned unit, a dedicated user, a data
directory outside the home) is the other half of the story — use it when the
relay is a server for other people rather than for your own devices.

## Production (systemd + reverse proxy)

### 1. Install the package and the data directory

```sh
sudo npm i -g nia-relay
sudo install -d -o nia -g nia /var/lib/nia
```

That is the whole install: no source copy, no `npm install` per host. (Upgrade
with `sudo npm i -g nia-relay@latest`.)

### 2. Run it as a service

The CLI prints a unit already pinned to this machine's Node and package paths:

```sh
nia-relay systemd-unit --user nia --data-dir /var/lib/nia \
  | sudo tee /etc/systemd/system/nia-relay.service
sudo systemctl daemon-reload
sudo systemctl enable --now nia-relay
curl -s http://127.0.0.1:27641/health   # {"ok":true,"service":"nia-relay","version":"0.3.0"}
journalctl -u nia-relay -f            # logs
```

The generated unit is the one below (`User`, `ExecStart`, and
`ReadWritePaths=/var/lib/nia` filled in). Edit it if your layout differs —
but keep the hardening it carries:

```ini
[Unit]
Description=Nia relay
After=network-online.target
Wants=network-online.target

[Service]
Type=simple
User=nia
Group=nia
WorkingDirectory=/var/lib/nia
ExecStart=/usr/bin/node /usr/local/lib/node_modules/nia-relay/dist/bin/nia-relay.js --host 127.0.0.1 --port 27641 --db /var/lib/nia/relay.sqlite
# Behind the TLS proxy every device arrives from 127.0.0.1, so the pairing
# throttle (which is keyed on the client address) would put the whole relay in
# one bucket. The proxy sets X-Forwarded-For; trust it for that key only.
Environment=NIA_RELAY_TRUST_PROXY=1
# The counters behind /metrics are content-free, but they still say how big
# the deployment is. Set a token and put it in front of the route:
#   Environment=NIA_RELAY_METRICS_TOKEN=<a long random string>
# then fetch it with `Authorization: Bearer <that string>`.
Restart=on-failure
RestartSec=3
# The relay keeps ciphertext only, but it is still the one place devices trust:
# give it nothing else to reach.
NoNewPrivileges=true
ProtectSystem=strict
ProtectHome=true
PrivateTmp=true
ReadWritePaths=/var/lib/nia

[Install]
WantedBy=multi-user.target
```

The published package ships the compiled `dist/` tree, so `ExecStart` points at
`dist/bin/nia-relay.js`. In a source checkout the same command is
`node relay/bin/nia-relay.ts` — Node runs the TypeScript directly.

### With pm2 instead of systemd

The relay is an ordinary long-running Node process, so pm2 runs it too:

```sh
pm2 start "$(which nia-relay)" --name nia-relay -- \
  --host 127.0.0.1 --port 27641 --db /var/lib/nia/relay.sqlite
pm2 save && pm2 startup      # start it again after a reboot
```

`pm2 restart` and `pm2 stop` send SIGINT, which the relay handles as a
graceful shutdown (it closes the WebSockets and the SQLite file before
exiting), so the database stays consistent. The user pm2 runs as must be able
to write the `--db` path, and its logs land in `~/.pm2/logs/nia-relay-*.log`.

`ProtectHome=true` keeps `/home` out of reach; keep Node and the installed
package outside `/home` (a system NodeSource/nvm-free install is simplest).
`ExecStart` uses absolute paths, so it is safe under the service user.

### 3. Put TLS in front of it

**Caddy** (gets and renews certificates by itself; WebSockets work unchanged):

```caddyfile
relay.example.com {
    reverse_proxy 127.0.0.1:27641
}
```

**nginx** — WebSockets need the upgrade headers, and long-lived sockets need a
long read timeout:

```nginx
server {
    listen 443 ssl http2;
    server_name relay.example.com;

    ssl_certificate     /etc/letsencrypt/live/relay.example.com/fullchain.pem;
    ssl_certificate_key /etc/letsencrypt/live/relay.example.com/privkey.pem;

    location / {
        proxy_pass http://127.0.0.1:27641;
        proxy_http_version 1.1;
        proxy_set_header Upgrade $http_upgrade;
        proxy_set_header Connection "upgrade";
        proxy_set_header Host $host;
        proxy_set_header X-Forwarded-For $proxy_add_x_forwarded_for;
        proxy_read_timeout 1h;
        proxy_send_timeout 1h;
    }
}
```

Then every device uses:

```sh
NIA_RELAY_URL=https://relay.example.com
```

A desktop app launched from Finder has no shell environment: write the URL to
`<data dir>/relay-url` instead (one line, e.g. `~/.nia/relay-url`). The
environment, when set, still wins over the file. `NIA_EDGE_URL` and, for the
desktop app, `NIA_ZGX_EDGE` are accepted as legacy names for the same thing.

Firewall: expose **443 only**; the relay stays bound to `127.0.0.1`.

### If the relay has no TLS

The clients talk to a plain-`http` relay as configured: the address is the
deployment's own to choose, and a self-hosted relay behind a tunnel or on a
private network often has no TLS in front of it. Nothing is refused.

What that costs is worth knowing: the **match code** (crossing at
`POST /pair/join`) and every device's **bearer JWT** travel in the clear, so
anyone on the path can read them, redeem a code themselves, or act as a
device. The chat payloads are still sealed with the group key, so their
contents stay unreadable — the secrets above are the exposure. The engine
logs a warning at startup and the desktop app's Settings → Devices marks the
address; a relay on **this** machine (`127.0.0.1`, `localhost`, `::1`) is not
marked, since its traffic never leaves the machine.

Put TLS in front of the relay when it is reachable from another network; the
match code and the tokens are worth it. Caddy or nginx in front of the
`127.0.0.1` bind is enough (see above).

## Data and backup

Everything is in the SQLite file (`NIA_RELAY_DB`), in WAL mode. Public keys,
membership, ciphertext, and timing — no private key, group key, or plaintext
chat. Back it up with SQLite's own tool so a running relay stays consistent:

```sh
sudo -u nia sqlite3 /var/lib/nia/relay.sqlite ".backup '/var/lib/nia/relay-$(date +%F).sqlite'"
```

Copying the `.sqlite`, `-wal` and `-shm` files together works too, but stop the
service first. Losing this file loses group membership; devices keep their own
local data, so they can pair again.

**One secret sits beside that file.** The relay keys the match-code verifiers
it stores with a pepper — `HMAC-SHA256(pepper, PBKDF2(code, salt))` — and the
pepper is not in the database. That is what makes a stolen backup useless: it
holds no way to check a guess, so a six-digit code cannot be enumerated out of
it. The pepper is read from `NIA_RELAY_PEPPER` (64 hex characters or base64),
or from `<database>.pepper` (mode 0600) made on first run.

Back the pepper up **apart from** the database. If one backup holds both, it
is worth as much as the codes it protects, and the guarantee above is gone.
Setting `NIA_RELAY_PEPPER` in the unit file keeps it out of the data
directory entirely:

```ini
Environment=NIA_RELAY_PEPPER=<64 hex characters>
```

Rotating it invalidates the codes open at that moment (they live ten minutes)
and nothing else: group membership and the group keys are between the
devices, not the relay.

## Automatic updates

The relay can update itself from the npm registry — `self-update` checks once,
and `--auto-update <interval>` (or `NIA_RELAY_AUTO_UPDATE`) does it on a timer
while the relay runs:

```sh
sudo nia-relay self-update             # check now, install if newer
nia-relay --auto-update 24h            # check every 24h
```

On a timer the relay checks the registry; when a newer `nia-relay` is
published it runs `npm install -g --prefix <prefix> nia-relay@<version>`,
exits, and the service manager relaunches it on the new code. The generated
unit/agent wires the interval in for you:

```sh
sudo nia-relay systemd-unit --data-dir /var/lib/nia --auto-update 24h \
  > /etc/systemd/system/nia-relay.service
```

Three things worth knowing about that install:

- **It goes into the prefix the running copy lives under**, not the prefix
  `npm` would pick by default. The copy's own path decides it (`--prefix`),
  so a relay installed under `/usr/local` is replaced in place, and one under
  an fnm/nvm prefix is replaced there. Without this the new version lands
  next to the running copy and the service keeps serving the old code — even
  after a restart.
- **The `npm` next to the running `node` is the one that runs**, because a
  service's `PATH` is short (launchd and systemd give a handful of
  directories). `NIA_RELAY_NPM` overrides it with an absolute path.
- **The exit is non-zero**, so a unit with `Restart=on-failure` relaunches it
  too — a clean exit is not a failure, and the relay would stay down instead
  of coming back on the new code.

`self-update` does the same install and then restarts the service it finds
installed (the launchd agent, the systemd user unit, or the root-owned
systemd system unit), so the new code is what runs. `--no-restart` keeps it
to the install alone; `--check` only reports whether a newer version exists.

With auto-update on, the unit switches to `Restart=always` (the update relies
on that restart); without it, it uses `Restart=on-failure`. launchd's
`KeepAlive` already relaunches on any exit, and the plist adds an
`EnvironmentVariables` entry for the interval.

Two limits to know:

- **It only upgrades an npm-installed copy.** Running the sources from a
  checkout logs "not an npm install" and stays put, so a global install never
  lands next to a checkout you are editing.
- **The service user must be able to write the npm prefix.** `npm install -g`
  writes to the prefix the relay is installed under; the `nia` user of the
  production unit cannot write `/usr/local`. Install Node *and* the package
  under a prefix that user owns (nvm/fnm, or `npm config set prefix /opt/nia`),
  or keep auto-update off and upgrade manually below. When the install fails
  (for example `EACCES`), the relay logs it, keeps running the old version, and
  retries on the next interval.

## Upgrading manually

```sh
sudo npm i -g nia-relay@latest
sudo systemctl restart nia-relay     # launchd: launchctl kickstart -k gui/$(id -u)/sh.nia.relay
```

`nia-relay self-update` does both halves — the install into the prefix the
running copy is under, and the restart of the installed service — so a manual
upgrade is one command. The two lines above are the same thing spelled out.

The package version is the app's version — the release tag, `Cargo.toml` and
`relay/package.json` carry one number. The npm package is published from that
release, but only when the relay's own content changed, so the version on npm
can lag the app's (see "Publishing the npm package"). Devices do not need to
match it (the wire protocol is versioned). The schema is created with
`CREATE TABLE IF NOT EXISTS` at startup, so a restart on an existing database is
safe. Back up first anyway — there is no down-migration if a future change
rewrites a table.

**0.4.0 — the match-code pepper.** This is the release that keys the stored
verifiers. Upgrading is the point at which a stolen database stops being a code
oracle, so upgrade the relay **before** the apps that show six digits: an old
app's eighteen-digit codes keep working against 0.4.0, while a six-digit code
registered on an older relay is stored unkeyed and can be enumerated out of a
backup. (0.4.0 is the last release under the old numbering — the next one
carries the app's version, which is a bigger number.)

Two things to know at the switch:

- Codes open at that moment stop verifying (their rows hold the old, unkeyed
  verifier). They live ten minutes anyway — ask for a fresh one.
- The pepper file appears beside the database on first start
  (`<database>.pepper`, mode 0600). Move it out of the data directory, or set
  `NIA_RELAY_PEPPER` in the unit instead — see "Data and backup".

`GET /health` answers the running version, so a relay that still says `0.3.x`
is the thing to look at when a pairing is refused. Devices already paired are
unaffected: membership and group keys are between the devices, not the relay.

Rolling back is the same command with `nia-relay@<previous>`.

## Publishing the npm package (maintainers)

The package is `nia-relay` (zero runtime dependencies). Node refuses to strip
TypeScript under `node_modules`, so published artifacts are compiled:

```sh
cd relay
npm install         # devDependencies: typescript + @types/node
npm test
npm publish         # prepublishOnly runs the tests, prepack builds dist/
```

`npm pack --dry-run` shows the tarball: `dist/` (compiled JavaScript),
`package.json`, `README.md`, `DEPLOY.md`. `npm start` and `npm test` in a
checkout still run the TypeScript sources directly.

In CI, the `relay` job in `.github/workflows/release.yml` publishes with npm
**Trusted Publishing**: GitHub's OIDC token authenticates the publish, so no
`NPM_TOKEN` secret exists. It rides the app's `v<version>` release tag and
carries the same version number: the tag, `Cargo.toml` and
`relay/package.json` are one version. The package is published only when the
relay's own **content** changed — the job compares what it would publish with
what npm already has, file by file (the manifest's version aside), and skips
the publish when they are the same. So the version on npm may lag the app's
version, and `npm view nia-relay versions` may not list it: that is expected,
and `npm i -g nia-relay@latest` installs the newest one that was published.
`scripts/release.sh` bumps the app's version and the relay's together, so they
never drift apart. Provenance is attached automatically.

The trust is configured once on npmjs.com: the package's **Settings → Trusted
Publisher** names `blankPen` / `Nia` / `release.yml`, with the `npm publish`
action allowed. If `repository.url` in `package.json` stops matching the GitHub
repo, every publish fails with `ENEEDAUTH` — npm checks it, case-sensitively.

## What the relay can and cannot see

- Sees: device ids, public keys, group membership, connection timing, the
  ciphertext of chat rows/pushes/checkpoints.
- Does not see: private keys, group keys, message content, file content.
- Still plaintext: the **registry room's metadata** (chat titles, pins, device
  lists) — that room is merged by the relay, so sealing it means changing the
  protocol (`docs/plans/2026-12-02-device-pairing.md`, "What 'ciphertext only'
  covers").

One relay can serve several groups and devices; there is no per-user account.
Anyone who can reach it can *try* a match code, but only a device holding the
right six digits joins the group — and the code is rate-limited, one-shot and
short-lived.
