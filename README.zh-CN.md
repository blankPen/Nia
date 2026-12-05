# Nia

在本地管理你的编码 agent（Claude Code、Codex、Cursor、OpenCode、Devin、Grok、Hermes、Pi、Antigravity、Muse Code、fx），也可以打开多设备同步。

*[English](README.md) | 简体中文 | [한국어](README.ko.md) | [日本語](README.ja.md) | [Español](README.es.md)*

![Nia 桌面应用](docs/media/readme/app-screenshot.jpg)

## 桌面应用

从 [GitHub Releases](https://github.com/blankPen/Nia/releases/latest) 下载对应平台的最新版本：

- **macOS**（Apple 芯片，macOS 13+）— `nia-<version>-macos-arm64.dmg`
- **Windows** — `nia-<version>-windows-x86_64-setup.exe`
- **Linux** — `nia-<version>-linux-<arch>.tar.gz`，解压后运行里面的 `install.sh`

不用账号，也不用联网，会话就存在这台设备上。桌面应用基于 [zgx](https://github.com/zeronsh/zgx) 构建（原生 Rust 与支持热重载的 Luau 界面，支持插件、模板和主题），并会自动更新。

## 无界面运行（CLI）

适用于服务器等没有显示器的机器，比如在你合上笔记本之后继续跑 agent 的 VPS。仅支持 Linux：

```bash
curl -fsSL https://raw.githubusercontent.com/blankPen/Nia/main/scripts/install.sh | sh
nia status
```

安装脚本会把引擎作为后台服务拉起来，重启之后也会自己回来。

```bash
nia status      # 查看本地/同步模式和引擎状态
nia update      # 更新到最新版本
nia daemon start|stop|restart|status
```

## 多设备同步（可选）

和一台已有的设备配对，就可以在一台设备上起 agent，换另一台设备接着看、接着操作：

```bash
nia daemon stop
nia login        # 输入另一台设备显示的六位码；nia logout 退出设备组
nia daemon start
```

配对后两台设备同属一个设备组，可以读写彼此工作区里的文件，所以只和信任的设备配对。所有内容都经由你自己的 relay 传输，且只有密文——relay 不持有私钥、配对码、会话或文件。已有的本地会话不会被上传。

## 赞助

感谢 [The Context Company](https://www.thecontextcompany.com/) 对 Nia 的赞助。你也可以[通过 GitHub 成为赞助者](https://github.com/sponsors/zeronsh)，资助 Nia 的开发。

---

想参与开发，或者好奇它怎么跑起来的？[Ask DeepWiki](https://deepwiki.com/zeronsh/zeron)，阅读 [ARCHITECTURE.md](ARCHITECTURE.md)，或查看 [CONTRIBUTORS.md](CONTRIBUTORS.md) 和 [apps/zgx/README.md](apps/zgx/README.md)。

采用 [MIT License](LICENSE)。
