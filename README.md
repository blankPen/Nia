# Nia

Control your coding agents (Claude Code, Codex, Cursor, OpenCode, Devin, Grok, Hermes, Pi, Antigravity, Muse Code, fx) locally by default, with optional multi-device sync.

*English | [简体中文](README.zh-CN.md) | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Nia desktop app](docs/media/readme/app-screenshot.jpg)

> **This is Nia**, an independent development of
> [Zeron](https://github.com/zeronsh/zeron) (MIT, © 2026 Wing). It no longer
> follows the upstream project: its own releases, its own relay, no hosted
> services, and its own name. See [INDEPENDENCE.md](INDEPENDENCE.md) for what
> that means exactly.

## Desktop app

Download the latest release for your platform from [GitHub Releases](https://github.com/blankPen/Nia/releases/latest):

- **macOS** (Apple silicon, macOS 13+) — `nia-<version>-macos-arm64.dmg`
- **Windows** — `nia-<version>-windows-x86_64-setup.exe`
- **Linux** — `nia-<version>-linux-<arch>.tar.gz`, then run its `install.sh`

No account or network connection is needed; sessions stay on your device. The desktop app is built on [zgx](https://github.com/zeronsh/zgx) (native Rust with a hot-reloading Luau UI supporting plugins, templates, and themes) and updates itself.

## Headless (CLI)

For servers and other machines without a display, such as a VPS that keeps agents running after you close your laptop. Linux only:

```bash
curl -fsSL https://raw.githubusercontent.com/blankPen/Nia/main/scripts/install.sh | sh
nia status
```

The installer starts the engine as a background service that survives reboots.

```bash
nia status      # local/synced mode and engine status
nia update      # update to the latest release
nia daemon start|stop|restart|status
```

## Multi-device sync (optional)

Pair this device with one you already use to start an agent on one device and follow or drive it from another:

```bash
nia daemon stop
nia login        # type the six-digit code the other device shows; nia logout leaves the group
nia daemon start
```

Pairing puts the devices in one group: they can read and write each other's workspace files, so only pair devices you trust. Everything travels through your own relay, ciphertext only — the relay never holds a key, a code, a chat or a file. Existing local sessions are never uploaded.

## Sponsors

Nia is built on [Zeron](https://github.com/zeronsh/zeron), whose development was sponsored by [The Context Company](https://www.thecontextcompany.com/). You can help fund Nia's development by [becoming a sponsor on GitHub](https://github.com/sponsors/blankPen).

---

Developing or curious how it works? Read [ARCHITECTURE.md](ARCHITECTURE.md), or see [CONTRIBUTORS.md](CONTRIBUTORS.md) and [apps/zgx/README.md](apps/zgx/README.md). For the upstream project's architecture, see [DeepWiki](https://deepwiki.com/zeronsh/zeron).

Licensed under the [MIT License](LICENSE).
