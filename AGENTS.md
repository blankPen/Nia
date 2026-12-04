# AGENTS.md

给在这个仓库里工作的 AI agent 的说明：代码、命令、约定与边界。

> `.gitignore` 排除了 `CLAUDE.md`、`.claude/`、`.agents/`：这些是本地的，不进仓库。Claude Code 读不到 `AGENTS.md`，本机放一个 `CLAUDE.md` 写着 `@AGENTS.md` 即可（同样不入库）。

## 这个项目是什么

Nia —— 本地优先的多设备编码代理控制器。你在这台机器上驱动 Claude Code、Codex、Cursor、Devin、OpenCode、Grok、Hermes、Pi、Antigravity、Muse 等代理；会话留在本机，可选地通过自建 relay 在多设备间同步。

## 两个 Cargo workspace

- **根 workspace**（`Cargo.toml`）：33 个 crate + `apps/nia`。`apps/nia` 产出两个二进制：`nia`（CLI/引擎内联，headless 用）与 `nia-engine`（后台引擎助手）。
- **`apps/zgx`**：桌面应用，**独立的 workspace，有自己的 `Cargo.lock`**。它依赖 zgx 框架的固定 rev（`apps/zgx/Cargo.toml` 里 `zgx = { git = "https://github.com/zeronsh/zgx", rev = "95e8d09…" }`），zgx 带 `[patch.crates-io]`，所以两个 workspace 不能合。编译出的二进制叫 `nia-zgx`，打包成 `Nia.app` 后里面的可执行文件才叫 `nia`。

## 常用命令

根 workspace：

```bash
cargo build                                   # 全量编译
cargo test -p nia-engine                      # 单个 crate
cargo test -p nia-engine --lib pairing::tests::x   # 单个测试
scripts/ci/test-core.sh                       # CI 的核心套件（nextest + ci profile，滤掉慢测）
```

`scripts/ci/test-core.sh` 用 `cargo nextest`（本机默认没装：`cargo install cargo-nextest`）。它的 `ci` profile 滤掉了慢测与 soak 测（`scripts/ci/nextest.toml`），也会把时序敏感的用例标成 FLAKY 而不是直接失败。

桌面端（`apps/zgx`，独立 workspace）：

```bash
cd apps/zgx
cargo run --release -- main                  # 起主窗口
cargo test --bin nia-zgx                     # 桌面端单测
cargo test --test '*'                        # 桌面端集成测试（apps/zgx/tests/*.rs）
```

Luau 界面测试需要 zgx 的 CLI（`zgx test ui`）：

```bash
REV=$(sed -n 's/^zgx = .*rev = "\([0-9a-f]*\)".*/\1/p' apps/zgx/Cargo.toml)
cargo install --locked --git https://github.com/zeronsh/zgx --rev "$REV" \
  zgx-script --bin zgx --features inspect --root ~/zgx-cli
scripts/ci/test-zgx.sh ui ~/zgx-cli/bin/zgx   # 全部 Luau 用例
scripts/ci/test-zgx.sh rust                   # 桌面端单测，已知失败自动跳过
scripts/ci/test-zgx.sh tests                  # 集成测试，已知失败自动跳过
cd apps/zgx && zgx test ui "<名字过滤>"         # 只跑子集（按用例名过滤）
```

relay 与脚本：

```bash
cd relay && npm test                         # node --test
python3 -m unittest discover -s scripts/tests -p 'test_ci_*.py'   # 需 Python ≥ 3.11（tomllib）
```

本机默认 `python3` 是 3.9（没有 `tomllib`），要用 `python3.12 -m unittest discover …`。

移动端绑定（提交进仓库，CI 校验不漂移）：

```bash
cargo build --locked -p nia-mobile --lib
cargo build --locked -p nia-mobile --bin uniffi-bindgen --features bindgen
target/debug/uniffi-bindgen generate --library target/debug/libnia_mobile.so \
  --language swift --out-dir <dir>
diff -u apps/ios/Nia/Core/Generated/nia_core.swift <dir>/nia_core.swift
```

重新生成用 `scripts/ios/build-core.sh`（会一并更新 Swift、头文件与 modulemap）。

## 架构要点

- **进程模型**：桌面 app **不链接引擎**，通过 localhost IPC（发布版 27654 / 开发版 27871）连一个 detached 的后台引擎。关掉 app 不停引擎，引擎空闲后自己退出。`crates/launch`、`apps/zgx/src/engine/manager.rs`。
- **认证与工作区是两个状态机**：`AuthState`（`SignedOut`/`NeedsOrganization`/`SignedIn`，会变）与 `WorkspaceScope`（`Local`/`Synced`/`Development`，引擎启动时定下，不再变）。引擎不会因为登录状态变化就换存储库或挂上在线传输。
- **存储**：`~/.nia`（Windows `%LOCALAPPDATA%\Nia`）。`Local` scope 用 `profiles/local/`，`Synced` 用 `orgs/{org_id}/{user_id}/`。会话文档是 Loro CRDT（`crates/doc`）+ SQLite，跨设备同步在 `crates/sync`。
- **协议与文档**：`crates/proto` 是线上类型（引擎与客户端共享）；`crates/doc` 是会话文档与命令载荷。设备间经 relay 传密文。
- **harness**：`crates/harness` 包装各家代理（Claude Code、Codex、Cursor、Devin、OpenCode、Grok、Hermes、Pi、Antigravity、Muse、Fx、Mock），用它们各自的 MCP / ACP / CLI 协议驱动。
- **`crates/mcp`**：Nia 反过来给代理的 MCP server —— 代理用它开子会话、看设备、发远程命令。
- **移动端**：`crates/mobile` 定义 UniFFI，Swift（UIKit）与 Kotlin（Compose）只负责画界面与手势；Rust 那边做同步、文本排版、虚拟化、终端模拟。手机上不跑代理。
- **relay**（`relay/`，Node）：只做传输，**从不持有私钥或群组密钥**。配对码用 ed25519 签名（域分隔 `nia/pair-code/v1`，线格式版本 2），群组密钥用 X25519 + HKDF 包装。
- **界面**：`apps/zgx/ui` 是 Luau（热重载），`ds/` 是设计系统，主题 token 命名空间是 `$nia.*`，模板是 `nia-v2` / `nia-v3`，插件是签名的 `.nia-plugin`。
- **更新**是事务式的：新版本先试运行，确认就绪才切换；失败就回滚存储。

## 约定与边界

- **`INDEPENDENCE.md` 是这个 fork 的边界**：哪些指向上游、哪些是自己的、哪几处改名有代价。上游的署名与链接（`zeronsh/zeron`、`zgx.zeron.sh`）**必须保留**（MIT 要求）；自己的域名、发布渠道、relay 是自己的。
- **术语以 `CONTEXT.md` 为准**，架构细节看 `ARCHITECTURE.md`，决策记录在 `docs/adr/`。
- **本地按改动选测试，全量交给 CI**。仓库自己就有这套机制：`scripts/ci/plan.py` 按改动路径选套件（core / cursor / installer / voice / windows / macos / ios / android / zgx）。别默认跑 `cargo test --workspace`。
- **已知失败登记在 `scripts/ci/zgx-known-failures.txt`**（`rust:` / `tests:` / `luau:` 三类）。改动前先查它；一个登记项又通过了，就删掉那行。
- **`CODEOWNERS`**：`scripts/ci/`、`scripts/package-*`、`scripts/ios/`、`apps/android/app/build.gradle.kts`、`.github/` 需要 owner 复核。
- **改名要小心两处**：`crates/env` 是部署环境变量的旧名兼容层（新前缀优先）；Windows 的 CLI shim 标记头在改名前写下的字样必须保持旧样，否则认不出旧安装的 shim。
- 仓库**没有** fmt/clippy 门禁，也没有 `CONTRIBUTING.md`；规矩散在这些文档与 `scripts/ci/` 里。
