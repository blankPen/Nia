# Nia — independent development

Nia is a fork of [Zeron](https://github.com/zeronsh/zeron) (MIT, © 2026 Wing),
developed independently. This document records what "independent" means here,
so the boundary stays deliberate rather than accidental.

## The two stages

Work was split deliberately:

1. **Cut the upstream tie** (done) — nothing in the code, the build, the
   release pipeline or the running app reaches `zeronsh/zeron` or `zeron.sh`.
2. **Rename** (done) — the product name, the crate names, the bundle
   identifiers, the environment variables, the URL scheme and the data
   directory all say "Nia" now.

Stage one was done first on purpose: renaming while upstream URLs were still
baked in would have hidden which of the two was actually breaking.

## What was renamed

| What | Before | After |
| --- | --- | --- |
| Product name | Zeron | Nia |
| Rust crates | `zeron-engine`, `zeron-cli`, … | `nia-engine`, `nia-cli`, … |
| Binaries | `zeron`, `zeron-engine` | `nia`, `nia-engine` |
| Desktop bundle | `Zeron.app` | `Nia.app` |
| Data directory | `~/.zeron` (`%LOCALAPPDATA%\Zeron`) | `~/.nia` (`%LOCALAPPDATA%\Nia`) |
| Environment variables | `ZERON_RELAY_URL`, … | `NIA_RELAY_URL`, … |
| URL scheme | `zeron://` | `nia://` |
| Bundle identifiers | `sh.zeron.ios`, `sh.zeron.android` | `sh.nia.ios`, `sh.nia.android` |
| Plugin and template manifests | `zeron-plugin.json`, `.zeron-template` | `nia-plugin.json`, `.nia-template` |
| Templates | `zeron-v2`, `zeron-v3` | `nia-v2`, `nia-v3` |
| Luau plugin API | `zeron.t`, `zeron.place`, `zeron.on`, … | `nia.t`, `nia.place`, `nia.on`, … |
| Theme tokens | `zeron.space.*`, `zeron.tone.*` | `nia.space.*`, `nia.tone.*` |
| Android package | `sh.zeron.android` | `sh.nia.android` |
| iOS targets | `Zeron`, `ZeronTests`, `ZeronLiveActivity` | `Nia`, `NiaTests`, `NiaLiveActivity` |

## What still points upstream, and why

| What | Where | Why it stays |
| --- | --- | --- |
| `zgx` crates | `apps/zgx/Cargo.toml` | Our own fork, `blankPen/zgx` (of upstream `zeronsh/zgx`), pinned to a fixed rev. We sync from upstream by hand and bump the rev when we do; upstream attribution stays. |
| `gpui-component` | via zgx | Same: an upstream crate at a pinned revision. |
| MIT / Apache-2.0 notices | `LICENSE`, `THIRD_PARTY_NOTICES.md` | Required by the licences. The original copyright holders stay named. |
| Theme provenance | `crates/theme/src/builtins.rs` | The `source` metadata records where a theme came from. Rewriting it would misattribute the work. |
| `commit_credit` trailer | `crates/engine/src/commit_credit.rs` | Adds a co-author trailer to local git commits. Makes no network request; opt-in, off by default. |
| Upstream repository links | `README*.md`, `ARCHITECTURE.md`, `docs/` | Attribution and history: they name the project Nia was forked from. |
| DeepWiki link | `README.md` | A read-only index of the upstream project's architecture. Useful, and not a runtime dependency. |
| Windows feed migration | `crates/update/src/windows.rs` | Moves an install made by upstream Zeron onto this project's feed. It has to name the upstream feed to do that. |

## What was changed to cut the tie

**The update channel.** The updater follows the release feed at this
repository's GitHub releases — the latest one's asset downloads, where
`manifest.json`, `latest.txt` and every artifact are assets of that release.
The Windows install's feed migration moves an old install off the upstream
feed onto this one. The beta channel is the release tagged `beta`, each beta
replacing its files; a deployment that hosts its own releases names its feed
in `NIA_RELEASES_URL` (and `NIA_BETA_RELEASES_URL` for its beta).

**The install script.** `scripts/install.sh` fetches from this repository's
releases. Its `NIA_BASE_URL` override still works, for a mirror or a
self-hosted feed.

**The release pipeline.** The Cloudflare R2 bucket that upstream published to
is gone. Releases are GitHub Releases, and the manifest, the per-version
manifest and `latest.txt` are published beside the artifacts.

**The relay address.** The engine's default relay is the self-hosted
`http://49.235.61.172:27641/`, configurable with `NIA_RELAY_URL`. A plaintext
relay is used as configured and warned about, not refused. The iOS
app reads its relay from the `NIARelayURL` Info.plist key.

**Account sign-in.** There is none. The upstream WorkOS client (and every
exchange, refresh and organization call behind it) is gone from the engine,
the client, the desktop app and both mobile apps. A Nia device's identity is
device pairing — it needs no provider and no account: an Ed25519/X25519 key
on disk, an eighteen-digit match code to join a group, and the group's key
handed over by a member.

**The hosted model list.** `crates/engine/src/hosted_models.rs` serves it only
from a host the deployment names in `NIA_HOSTED_MODELS_HOST`. Unset means off.

## Configuring a deployment

| Variable | Effect |
| --- | --- |
| `NIA_RELAY_URL` | The relay's base URL (default `http://49.235.61.172:27641/`). |
| `NIA_RELEASES_URL` | The release feed's base URL, for a deployment that hosts its own releases. |
| `NIA_BETA_RELEASES_URL` | The beta feed's base URL, when it is not the stable feed's `beta/`. |
| `NIA_HOSTED_MODELS_HOST` | Hosts allowed to serve the hosted model list. Unset means off. |
| `NIA_DATA_DIR` | Where the engine keeps its data (default `~/.nia`, `%LOCALAPPDATA%\Nia`). |
| `NIA_IPC_PORT` | The engine's local IPC port (default `28654`). |
| `NIA_HARNESS` | The harness chats start on when nothing else says (default `claude-code`). |
| `NIA_DEVICE_NAME` | The name this device is known by. |
| `NIA_EDGE_TOKEN` | The dev bearer: a test-only identity, in place of a pairing (`NIA_PAIRING=0`). |
| `NIA_ORG_ID` | The dev workspace's group name, with `NIA_EDGE_TOKEN` (default `dev-org`). |
| `NIA_AUTO_UPDATE` | `1`/`true`/`yes` lets a headless daemon update itself; `0`/`false`/`no` doesn't. |
| `NIA_SERVICE_UNIT` | The systemd unit the engine runs as (`nia.service` by default). |
| `NIA_TELEMETRY_URL` | Where crash reports go. Unset means none. |
| `NIARelayURL` (Info.plist) | The relay the iOS app talks to. |

### The old names still work

The rename moved the variables from the `ZERON_` prefix to `NIA_`, and a
deployment's environment — a systemd unit, a `~/.nia/env` file, a shell
profile — keeps the old names until someone edits it. So both prefixes are
read: `NIA_` first, `ZERON_` as the fallback (`crates/env`). The systemd unit
that `nia daemon install` writes captures both.

Two renames are not free:

- **The data directory.** The first start on a machine that has an upstream
  install moves `~/.zeron` to `~/.nia` (and `%LOCALAPPDATA%\Zeron` to
  `%LOCALAPPDATA%\Nia`), the same one-shot adoption the 0.2.0 rename from
  `.comet-native` did. A move that fails is not an error: the data stays
  where it is.
- **Bundle identifiers.** A new `sh.nia.ios` is a different app to iOS and a
  new `sh.nia.android` is a different app to Google Play: an existing install
  is not upgraded by the new one, it sits beside it, and its Keychain entries
  (the iOS app's credentials) are not carried over.
- **Pairing codes.** The signed, self-describing code is gone: pairing is a
  six-digit match code the relay holds only as a PBKDF2 verifier, and the
  group key is agreed over X25519 (domain `nia/pair-group/v1`,
  `crates/client/src/pairing.rs`). An upstream app's pairing — and any group
  key it held — is not compatible: pair the devices again.

## What still needs a decision

These point at a `nia.sh` domain that does not exist yet. They are the
product's own surface — the website, the install script, the release
downloads — so they want the deployment's real address, not a guess.

| What | Where |
| --- | --- |
| The website | `README*.md`, `apps/android/README.md`, the desktop UI's links |
| The install script URL | `apps/zgx/ui/demos/files_snapshot.luau` |
| The release download URL | `apps/android/README.md` |
| The edge service | `crates/engine/src/hosted_models.rs`, `apps/nia/src/crash.rs` |
| The staging site | `apps/zgx/src/engine/manager.rs`, `apps/zgx/plugins-dev/rig/` |

The edge and the staging site are upstream's hosted services. Both are
already optional: the edge's URL comes from `NIA_RELAY_URL`, and the crash
reporter's from `NIA_TELEMETRY_URL` (unset means no reporting).

## Licensing

Nia's own code is MIT (© 2026 Wing). Nia is a derivative work under the
same terms: the original copyright notice stays in `LICENSE`, and the
third-party notices in `THIRD_PARTY_NOTICES.md` stay as they are. `LICENSE`
carries an additional copyright line for Nia's own changes.
