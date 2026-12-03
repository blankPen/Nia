# Nia — independent development

Nia is a fork of [Zeron](https://github.com/zeronsh/zeron) (MIT, © 2026 Wing),
developed independently. This document records what "independent" means here,
so the boundary stays deliberate rather than accidental.

## The two stages

Work is split deliberately:

1. **Cut the upstream tie** (done) — nothing in the code, the build, the
   release pipeline or the running app reaches `zeronsh/zeron` or `zeron.sh`.
2. **Rename** (not done) — the product name, crate names, bundle identifiers
   and data directories still say "Zeron". Stage two changes them.

Stage one was done first on purpose: renaming while upstream URLs were still
baked in would have hidden which of the two was actually breaking.

## What still points upstream, and why

| What | Where | Why it stays |
| --- | --- | --- |
| `zgx` crates | `apps/zgx/Cargo.toml` | Pinned to a fixed rev (`95e8d09`) of `zeronsh/zgx`. A pinned rev does not follow upstream; it changes only when someone bumps it by hand. Forking zgx is the next step if the pin ever needs to go. |
| `gpui-component` | via zgx | Same: an upstream crate at a pinned revision. |
| MIT / Apache-2.0 notices | `LICENSE`, `THIRD_PARTY_NOTICES.md` | Required by the licences. The original copyright holders stay named. |
| Theme provenance | `crates/theme/src/builtins.rs` | The `source` metadata records where a theme came from. Rewriting it would misattribute the work. |
| `commit_credit` trailer | `crates/engine/src/commit_credit.rs` | Adds a co-author trailer to local git commits. Makes no network request; opt-in, off by default. |
| DeepWiki link | `README*.md` | A read-only index of the upstream project's architecture. Useful, and not a runtime dependency. |

## What was changed to cut the tie

**The update channel.** The updater follows the release feed at this
repository's GitHub releases — the latest one's asset downloads, where
`manifest.json`, `latest.txt` and every artifact are assets of that release.
The Windows install's feed migration moves an old install off the upstream
feed onto this one. The beta channel is the release tagged `beta`, each beta
replacing its files; a deployment that hosts its own releases names its feed
in `ZERON_RELEASES_URL` (and `ZERON_BETA_RELEASES_URL` for its beta).

**The install script.** `scripts/install.sh` fetches from this repository's
releases. Its `ZERON_BASE_URL` override still works, for a mirror or a
self-hosted feed.

**The release pipeline.** The Cloudflare R2 bucket that upstream published to
is gone. Releases are GitHub Releases, and the manifest, the per-version
manifest and `latest.txt` are published beside the artifacts.

**The relay address.** The engine's default relay is `http://127.0.0.1:27641`
(a relay on the machine itself), configurable with `ZERON_RELAY_URL`. The iOS
app reads its relay from the `NIARelayURL` Info.plist key.

**Account sign-in.** The upstream WorkOS client id is gone. `crates/client`
reads `ZERON_WORKOS_CLIENT_ID` and the iOS app reads `NIAWorkOSClientId`; with
neither set, account sign-in is off. Device pairing — the identity this build
actually uses — needs no provider.

**The hosted model list.** `crates/engine/src/hosted_models.rs` serves it only
from a host the deployment names in `NIA_HOSTED_MODELS_HOST`. Unset means off.

## Configuring a deployment

| Variable | Effect |
| --- | --- |
| `ZERON_RELAY_URL` | The relay's base URL (default `http://127.0.0.1:27641`). |
| `ZERON_RELEASES_URL` | The release feed's base URL, for a deployment that hosts its own releases. |
| `ZERON_BETA_RELEASES_URL` | The beta feed's base URL, when it is not the stable feed's `beta/`. |
| `ZERON_WORKOS_CLIENT_ID` | The WorkOS client id, for a deployment with one. |
| `NIA_HOSTED_MODELS_HOST` | Hosts allowed to serve the hosted model list. |
| `NIARelayURL` (Info.plist) | The relay the iOS app talks to. |
| `NIAWorkOSClientId` (Info.plist) | The WorkOS client id the iOS app uses. |

The `ZERON_` prefix is still the upstream one — it is renamed in stage two,
along with the crate names, the bundle identifiers and the data directory.
Those renames are mechanical, but two of them are not free:

- **`ZERON_*` → `NIA_*`** — a deployment's `~/.zeron/env` keeps the old names
  until it is edited. Both prefixes can be read during the transition.
- **Bundle identifiers** — a new `sh.zeron.app` is a different app to macOS
  and to Google Play: an existing install is not upgraded by the new one, it
  sits beside it, and its Keychain entries (the iOS app's credentials) are
  not carried over.

## Licensing

Zeron's own code is MIT (© 2026 Wing). Nia is a derivative work under the
same terms: the original copyright notice stays in `LICENSE`, and the
third-party notices in `THIRD_PARTY_NOTICES.md` stay as they are. `LICENSE`
carries an additional copyright line for Nia's own changes.
