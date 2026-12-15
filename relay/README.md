# nia-relay

The self-hosted Nia relay: one Node process, no accounts.

Devices pair by typing each other's **six-digit match code**. From then on they
share a **group**, and the group's key never leaves the devices — the relay
stores and forwards membership and ciphertext only. It never holds a private
key, a group key, a match code, a chat, or a file.

Design and phasing: [`docs/plans/2026-12-02-device-pairing.md`](../docs/plans/2026-12-02-device-pairing.md).
Deploying it (systemd, TLS, backups): [`DEPLOY.md`](DEPLOY.md).

## Run

From npm (the package has no dependencies; Node ≥ 22.18):

```sh
npm i -g nia-relay
nia-relay                    # http://0.0.0.0:27641, db ~/.nia/relay.sqlite
nia-relay --help
npx nia-relay               # try it without installing
```

It listens on all interfaces (`0.0.0.0:27641`) — pass `--host 127.0.0.1` to
keep it to this machine, or set `NIA_RELAY_HOST`.

From a checkout:

```sh
cd relay
npm test            # node --test (no dependencies to install)
npm start           # http://0.0.0.0:27641, db ./nia-relay.sqlite
npm install && npm run typecheck   # optional: full TypeScript check
```

Run it at boot with one command — no service file to write, no `launchctl` or
`systemctl` to remember:

```sh
nia-relay daemon install      # macOS: a LaunchAgent; Linux: a systemd user unit
nia-relay daemon status       # is it running?
nia-relay daemon restart      # reload it after a change
nia-relay daemon uninstall    # stop it and remove the unit
```

The service starts with your user session and relaunches the relay after a
crash. It runs with the host, port and database you pass (the defaults above);
the other `NIA_RELAY_*` variables you have set — the pepper, the proxy flag —
are carried into it.

For a deployment you manage yourself (a root-owned unit behind a reverse
proxy), the CLI prints the unit for the machine it runs on:

```sh
nia-relay systemd-unit --data-dir /var/lib/nia   # Linux
nia-relay launchd-plist                            # macOS
```

Update the relay from the npm registry, or let it update itself in the
background (opt-in; only an npm-installed copy is upgraded, a source checkout
is left alone):

```sh
sudo nia-relay self-update            # check now, install if newer, restart the service
nia-relay --auto-update 24h           # check every 24h while it runs
```

The install goes into the npm prefix the running copy is installed under (so
it replaces that copy rather than landing beside it), and `self-update`
restarts the installed service afterwards. `--no-restart` skips the restart,
`--check` only reports.

Environment (flags win over these):

| Variable | Default | Meaning |
|---|---|---|
| `NIA_RELAY_PORT` | `27641` | Listen port |
| `NIA_RELAY_HOST` | `0.0.0.0` | Listen host |
| `NIA_RELAY_DB` | `~/.nia/relay.sqlite` (`nia-relay` CLI) / `nia-relay.sqlite` (`npm start`) | SQLite path |
| `NIA_RELAY_PEPPER` | a file beside the database | The secret that keys the stored match-code verifiers (64 hex characters or base64). Without it a stolen database is a code oracle. |
| `NIA_RELAY_TRUST_PROXY` | unset | `1` reads the client address from `X-Forwarded-For` (behind a reverse proxy) |
| `NIA_RELAY_METRICS_TOKEN` | unset | When set, `/metrics` requires `Authorization: Bearer <token>` |
| `NIA_RELAY_AUTO_UPDATE` | unset | Update interval (e.g. `6h`, `1d`); enables background self-update |
| `NIA_RELAY_NPM` | the `npm` next to `node` | Which `npm` the self-updater runs; set an absolute path when the service's `PATH` doesn't have one |

Requires Node ≥ 22.18 (native TypeScript type stripping and `node:sqlite`). No
npm dependencies.

## Device identity

A device is an Ed25519 signing key + an X25519 key-agreement key, generated on
the device. Its `device_id` is the first 16 bytes of `sha256(sign_pub)`, hex.

The device authenticates to the relay with a **self-signed EdDSA JWT**:
`sub = device_id`, `aud = "relay"`, `exp ≤ 5 min`. There are no passwords and no
relay-side secret; the relay verifies against `device.sign_pub`.

## Match code

A device makes a **six-digit match code** and registers only its stretched
form: `verifier = PBKDF2-HMAC-SHA256(code, salt, 120 000)` with a fresh 16-byte
salt. The code itself never reaches the relay, so the relay can recognise a
typed code without holding one.

What the relay *stores* is that verifier keyed by a pepper of its own:
`HMAC-SHA256(pepper, verifier)`. The pepper is not in the database, so the
database holds no way to check a guess — a stolen backup is not a code
oracle, and a six-digit code space cannot be enumerated out of a leak. The
pepper comes from `NIA_RELAY_PEPPER`, or from a file beside the database
(`<database>.pepper`, mode 0600) made on first run; **back it up apart from
the database** — a backup holding both is worth as much as the codes it
protects.

Codes are single-use and expire after 10 minutes; joins are rate-limited per
device and per address.

Holding the right code is the permission — there is nobody to approve. The
group's key is agreed over X25519 between the two devices (HKDF, domain
`nia/pair-group/v1`), so a leaked code costs a seat, not the contents.

`relay/fixtures/pairing-code.json` is the cross-language contract for the relay
JWT and device fingerprints: the Rust client (`crates/client/src/pairing.rs`)
generates it and both test suites assert it, so a format drift on either side
fails a test.

## API

All responses are JSON. `POST` bodies are JSON. Authenticated routes take
`Authorization: Bearer <relay JWT>`.

### `POST /pair/register`

Device A opens a group with a match code. It has no relay row yet, so it
proves itself with a JWT over the signing key it presents
(`aud = "relay-register"`, verified against `sign_pub`).

```json
{ "verifier": "…hex…", "salt": "…hex…", "group_id": "… (32 hex)",
  "sign_pub": "…hex…", "kex_pub": "…hex…", "name": "Mac" }
```

`204`. The relay upserts the device, ensures the group, records A's membership
and stores the verifier with its salt and expiry.

### `POST /pair/join`

Device B types A's match code.

```json
{ "code": "472913", "device_id": "…", "sign_pub": "…hex…",
  "kex_pub": "…hex…", "name": "Pixel" }
```

```json
{ "groupId": "…", "peerKexPub": "…hex… | null", "peerDeviceId": "… | null",
  "needsKey": false, "expiresAt": 0 }
```

- `400` — a malformed code, or `device_id` not the fingerprint of `sign_pub`.
- `404` — no registered code has that verifier.
- `409` — the code was already used, or the device is the one that opened it.
- `429` — rate limited (per device and per address).

`needsKey: false` means the group had no key yet: A's X25519 key comes back and
the two devices agree the key themselves. `needsKey: true` means the group
already had a key — a member must wrap it and leave it for B (`/pair/key`).

**Star membership.** Joining unions the joiner's non-revoked groups with the
one the code names, and the lexicographically smallest id survives. That makes
"B and C pair later → the two groups merge" deterministic without a
coordinator, and it is retry-safe.

### `POST /pair/name` *(auth)*

`{ "name": "…" }` — the name the group's other devices see this device by.
`200` with `{ "name": "…" }`; 1–64 characters.

### `POST /pair/attest` *(auth)*

`{ "kex_pub": "…hex…", "kex_sig": "…hex…" }` — the Ed25519 signature that
binds this device's key-agreement key to its identity, published again without
minting a match code. `200` with `{ "kexPub": "…" }`.

A device's row carries this signature from the moment it registers or joins;
a device that paired before attestations existed (or rotated its key) has none,
and a peer that cannot verify a key skips it whenever a group key is handed
over. Engines publish theirs once per run, so this is a repair, not a step
users take. Nothing about the group, its key or its membership changes.

### `POST /pair/key` *(auth)*

Deliver wrapped group keys to the other members of a group:

```json
{ "group_id": "… (32 hex)",
  "deliveries": [ { "device_id": "…", "wrapped_key": { "epk": "…", "nonce": "…", "ciphertext": "…" } } ] }
```

`204`. The caller must be a live member, each addressee must be one too, and a
device cannot deliver to itself. The relay stores ciphertext only. This is how
a later joiner receives the existing key, and how revocation hands the re-keyed
one to everyone who remains.

### `GET /pair/keys` *(auth)*

`{ "deliveries": [ { "groupId": "…", "wrappedKey": {…}, "createdAt": 0 } ] }` —
keys addressed to this device that it hasn't collected yet. Each delivery is
handed over **once**; uncollected ones expire after an hour.

### `GET /pair/peers` *(auth)*

```json
{ "deviceId": "…", "groups": ["…"], "revokedGroups": ["…"], "keySeed": "… | null", "keyPeer": "… | null",
  "peers": [ { "deviceId": "…", "name": "…", "lastSeen": 0, "kexPub": "…hex…", "groups": ["…"] } ] }
```

`revokedGroups` names the groups this device was removed from. A device that
is out of a group is not in `groups` any more, so without this it cannot tell
"I was removed" from "I was never there" — and it goes on pushing to a room
it is not in, every answer refusing it.

### `POST /pair/revoke` *(auth)*

`{ "device_id": "…" }` removes the device from every group it shares with the
caller. The group's key stays as it is: everything in the group's rooms is
sealed with it, and a new key would leave every row written under the old one
unreadable for good. The removed device's own sessions and conversations are
tombstoned (its history leaves the group with it), and the sockets it had
open are closed — the relay is what says who may reach which room. The answer
names the members that are left:

```json
{ "revoked": "…", "groupIds": ["…"], "members": [ { "deviceId": "…", "kexPub": "…" } ] }
```

### `GET /health`

`{ "ok": true, "service": "nia-relay", "version": "3.1.0" }` — the version is
the build that answered, from its `package.json` (the same number as the app's
release). It is how an upgrade (or a failed one) is seen from outside; a stale
relay is the first thing to rule out when a new client cannot pair.

## Rooms (phase 2, registry first)

Every room route takes a device relay JWT (`Authorization: Bearer …`, or
`?token=` on the socket) **and** requires the device to be a live member of the
group in the path. A non-member gets `403`; a bad token `401`; an unknown group
id shape `404`.

```
GET  /registry/{group}/rows?since=N     -> { seq, gcFloor, rows }
POST /registry/{group}/push             -> { batch, seq, applied }
POST /registry/{group}/rows             (alias of /push)
WS   /registry/{group}/ws?token=…       hello|push|presence|probe
```

The wire protocol is unchanged from the Workers `RegistryRoom`
(`hello` → `state {seq, full, gcFloor, rows, presence}`, `push {batch, ops}` →
`ack {batch, seq, applied}` plus a `rows {seq, rows}` broadcast to every member,
`presence {at}` → `presence {device, at}`, `probe` → `probe-ok {seq}`), and the
merge core is ported verbatim (`relay/src/registry-core.ts`), so a client
changes only the identity it presents. Rows are last-writer-wins per field on
hybrid-logical clocks; a batch is transactional and a stale write is a no-op.

The chat2 session room (log relay, loro checkpoints/tails/diffs) is ported too;
see `relay/src/chat-room.ts`.

## Device room

The byte pipe between one device (the host) and the devices paired with it
(clients). Authorization is pairing identity, not an account:

- `role=host` requires the caller to be the room's own device (`deviceId`).
- `role=client` requires the caller to share a live group with it.
- Everything else: `401` without a JWT, `403` without the relationship, `404`
  for an unregistered device.

```
WS   /device/{deviceId}/ws?role=host|client&connId=…&nudgeAck=1&token=…
POST /device/{deviceId}/nudge            { "chatId": "…" }
GET  /device/{deviceId}/sidecar/{name}
POST /device/{deviceId}/sidecar/{name}   (the room's own device only)
GET  /device/{deviceId}/status           -> { hostConnected, hostSockets }
POST /device/{deviceId}/claim            (wire parity with the Workers room)
```

Frame wire (unchanged from the Workers `DeviceRoom`, binary):
`uleb128 header-length ‖ UTF-8 JSON header ‖ payload`. Header
`{ s: streamId, k: kind, to?, from?, fromDevice? }`.

- client → relay: the relay stamps `from = connId` and `fromDevice = <the
  device the JWT proved>` and forwards to the host. Nothing a client puts in
  its own header reaches the host.
- host → relay: must carry `to`; the relay strips routing keys and delivers.
- Control frames use kind `" relay"` (byte-identical to the Rust client's
  `RELAY_KIND`) with payload `{ "error": code }`: `host_offline`, `host_closed`,
  `client_gone`, `client_closed`.
- A host socket is live for 75 s after its last inbound frame (hosts ping every
  10 s); a new host dial supersedes the old one (`4409`) without knocking
  clients off.
- Nudges are durable: one row per chat while the host is offline, replayed on
  join. A `nudgeAck=1` host acknowledges with a `nudgeAck` frame carrying the
  receipt's `{ chatId, token }`; an unacknowledged receipt is retried after
  5 s. At 4096 queued chats a new nudge is refused (`503`, retryable) and one
  wildcard receipt is left so the host sweeps every chat on its next join.
  A best-effort host (no `nudgeAck`) has delivered receipts retired as they
  are sent.

## Data

SQLite: `device` (public keys only), `grp` (with `key_seed`/`key_peer`),
`member`, `pair_code` (the peppered verifier and its salt), `key_delivery`,
`registry_meta`/`registry_row`, `chat_row`, `sidecar`, `nudge`/`nudge_reconcile`.
No column holds a match code or a key in the clear; every key column holds
ciphertext only.

## Status

Device identity, device auth, `/pair/*`, key delivery, the group-scoped registry
room, the device room (frames, liveness, supersede, control errors, durable
nudges) and the chat2 room (log relay, checkpoints, tails, diffs) are
implemented and tested. The hosted Workers edge is gone: this relay is the only
server, and the engine/CLI/desktop app default to
`http://49.235.61.172:27641/` (`NIA_RELAY_URL` overrides it; a plaintext address
is used as configured and warned about, not refused). One surface the edge used to carry has no
relay route yet — `/plugin-keys` (removed: plugin authorship is the signing key alone). Error telemetry is not the
relay's: a deployment that wants it points `NIA_TELEMETRY_URL` at its own collector, and unset (the
default) means reports stay on the device.
