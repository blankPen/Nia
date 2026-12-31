# AGENTS.md

给在这个仓库里工作的 AI agent 的说明：代码、命令、约定与边界。

## 这个项目是什么

Nia —— 本地优先的多设备编码代理控制器。你在这台机器上驱动 Claude Code、Codex、Cursor、Devin、OpenCode、Grok、Hermes、Pi、Antigravity、Muse 等代理；会话留在本机，可选地通过自建 relay 在多设备间同步。

## 两个 Cargo workspace

- **根 workspace**（`Cargo.toml`）：33 个 crate + `apps/nia`。`apps/nia` 产出两个二进制：`nia`（CLI/引擎内联，headless 用）与 `nia-engine`（后台引擎助手）。
- **`apps/zgx`**：桌面应用，**独立的 workspace，有自己的 `Cargo.lock`**。它依赖 zgx 框架的固定 rev（`apps/zgx/Cargo.toml` 里 `zgx = { git = "https://github.com/blankPen/zgx", rev = "8f1ef9a…" }`，是我们自己维护的 fork，从上游同步后手动 bump rev），zgx 带 `[patch.crates-io]`，所以两个 workspace 不能合。编译出的二进制叫 `nia-zgx`，打包成 `Nia.app` 后里面的可执行文件才叫 `nia`。

## 速度：先读这一节

每个会话都在自己的 worktree 里，**每 worktree 一份独立 target**（都放扩展盘），依赖产物靠 reflink 播种跨 worktree 复用（见下「构建产物与临时文件」）。实测（10 核 Apple silicon，2026-12，根 workspace）：

| 命令 | 耗时 |
| --- | --- |
| 新 worktree 第一次 `cargo test -p nia-engine --lib --no-run` | **3 分 18 秒** |
| 新 worktree 第一次 `cargo build -p nia --bin nia-engine`（**先播种**） | **2 分 30 秒**（重编 68 个 crate） |
| 同上，但不播种（依赖全冷编） | 4 分 30 秒（重编 538 个 crate） |
| 播种本身（reflink 克隆依赖产物） | 6 秒，零额外磁盘 |
| 同一 worktree 改完重建 lib 测试二进制（incremental） | ~8 秒 |
| 同一 worktree 改完 `cargo check -p nia-engine --lib`（暖） | ~3 秒 |
| `cargo check -p nia-engine --lib`（本 worktree 首次） | 49 秒 |
| 跑一个已编好的 lib 测试（含 cargo 自身开销） | ~10 秒 |
| nextest 跑已编译的 nia-proto lib 全量（139 个用例） | 0.9 秒 |
| 编 2 个引擎集成测试二进制（`--test a --test b --no-run`） | 51 秒 |
| `cargo test -p nia-engine --lib`（含 soak/慢测） | 3 分钟以上 |
| `cargo test -p nia-engine`（不带 `--lib`，64 个集成测试二进制） | 分钟级到十几分钟 |
| `cargo build --release --bin nia-zgx` | ~2.5 分钟 |
| `zgx test ui`（全量 Luau 用例） | ~10 分钟 |

**慢的不是测试本身，是选择了多大的编译范围。** 依赖（registry + git/zgx）靠 `scripts/seed-target.sh` 的 reflink 播种跨 worktree 复用；workspace 自己的 crate 是路径依赖、指纹带绝对路径，新 worktree 仍要各编一次冷启动——这 68 个 crate 是省不掉的。

### 内循环（每次改完）

```bash
scripts/dev.sh affected                       # 按改动只 check 受影响的 crate（首选）
scripts/dev.sh test nia-engine repos::        # nextest 跑 nia-engine 的 lib 测试，只跑名字含 repos:: 的
scripts/dev.sh bin nia-engine m5c_accounts_uploads_titles   # 点名单个集成测试二进制
scripts/dev.sh check-test nia-engine m5c_accounts_uploads_titles  # 只类型检查，不链接
scripts/dev.sh warm nia-engine                # 新 worktree 开工时后台预编测试二进制，同时去读代码
```

`scripts/dev.sh test` / `bin` 用 **cargo-nextest**（`brew install cargo-nextest`）：每个用例独立进程、真正并行、按 `scripts/ci/nextest.toml` 的 `ci` profile 排除慢测与 soak 测、flaky 会重试而不是直接失败。没有 nextest 时自动退回 `cargo test`，用同一份清单以 `--skip` 排除慢测。

等价的手写命令是 `cargo check --locked -p <crate> --lib` 和 `cargo nextest run --config-file scripts/ci/nextest.toml --profile ci -p <crate> --lib -E 'test(<过滤>)'`。先 `check`（不 codegen、不链接）再跑测试；一次只编一个 crate 的 lib 测试二进制。

### 不要用

| 不要 | 用 | 原因 |
| --- | --- | --- |
| `cargo test --workspace` / `cargo build` | `scripts/dev.sh affected` 或 `cargo check -p <crate> --lib` | workspace 级会把 33 个 crate 和 100+ 个测试二进制排进编译计划 |
| `cargo test -p nia-engine`（不带 `--lib`） | `scripts/dev.sh test nia-engine` | 会编 64 个集成测试二进制，每个都要重新链接引擎 |
| `cargo test -p <crate>`（不带 `--lib`/`--test`） | 同上加 `--lib`，或 `--test <名字>` 点名单个 | 该 crate 的全部集成测试二进制都会被编译 |
| `cargo build` / `cargo build --release` 做编译检查 | `cargo check` | release 带 thin LTO；检查错误不需要 codegen 和链接 |
| 全量 `zgx test ui` | `scripts/dev.sh ui <用例名>` | 全量约 10 分钟；`zgx test ui` 支持按名字过滤 |
| 改 Luau（`apps/zgx/ui`）还编 Rust | 不用编 | Luau 是热重载；只有改 `apps/zgx/src` 的 Rust 才 `scripts/dev.sh zgx-check` |

### 并发、后台与 CI

- 同一个 `target/` 同时只能有一个 cargo。`scripts/dev.sh` 的所有 cargo 路径都先经过 `scripts/target-lock.py` 对目标锁文件排他排队：拿不到锁会轮询等待、定期打印带持有者的心跳，拿到锁再 exec cargo，不会因撞锁直接失败（`NIA_CARGO_LOCK_TIMEOUT=秒` 可设等锁上限，默认 0 一直等）。普通 cargo 的锁是 `<target>/.nia-cargo.lock`；本机 huacnlee/cargo fork 忽略 `CARGO_TARGET_DIR`、所有 worktree 共用 `$CARGO_HOME/targets`，锁落在 `$CARGO_HOME/targets/.nia-cargo-lock-<仓库哈希>`（否则跨 worktree 串不住）。绕过 `dev.sh` 裸跑 cargo 时仍会看到 cargo 自己的 `Blocking waiting for file lock`，所以 worker / agent 验证一律走 `scripts/dev.sh`。别在同一个 worktree 里并行发两个 `dev.sh` cargo 命令（会串行排队）；不同 worktree 的 target 独立，互不锁。
- 同时开多个 worktree/会话时，各自 cargo 默认都会吃满核、互相拖慢；并行的会话用 `CARGO_BUILD_JOBS=4` 之类的上限（10 核机器上 2–3 个并发构建比较合适）。
- 预计超过 ~30 秒的命令放后台（`run_in_background`），继续读代码；靠完成通知，不要用 `sleep`/`until` 轮询。
- 日常验证按改动选 crate，不需要全量。`scripts/ci/test-core.sh` 是 CI 口径（cargo-nextest + `ci` profile），本地现在也能跑，但它是全量套件，不是内循环；日常用 `scripts/dev.sh`。等 CI 用 `gh run watch <id>` 一条命令放后台，别写轮询循环。

### 构建产物与临时文件

- **每 worktree 一份独立 target，都在扩展盘**：目录由 `~/.zshenv` 按「仓库哈希 + 工作区 + worktree 路径哈希」算出来（`/Volumes/Data2/nia-cache/cargo-target/<hash>/{root,apps/zgx}/<wt-hash>`），`scripts/shared-target.sh` 是同一套逻辑的仓库内版本，`scripts/dev.sh` 的每个子命令都会用它。外部依赖与 zgx 框架的产物路径无关，靠 `scripts/seed-target.sh` 用 APFS reflink 从已构建的其它 worktree 秒级播种复用；本仓库自己的 crate 是路径依赖，仍会各编一份。**target 长回 worktree 内**：`NIA_EXTERNAL_TARGET=0`。
- **新 worktree 第一次编译会自动播种**：`scripts/dev.sh` 的每个子命令在跑 cargo 前先调 `scripts/seed-target.sh --if-empty`（target 里还没有 `.rlib`/`.rmeta` 时才播，秒级、0 额外磁盘）。不播的话 registry + git(zgx) 依赖要整个重编一遍。播种只解决「依赖」，不解决「本仓库的 crate」——那些指纹带绝对路径，必然各编一份。
- **播种的是依赖产物，profile 仍要对得上**：cargo `check`（产 `.rmeta`）、`build`（产 `.rlib`）、`test`（产测试二进制）的指纹互不相同。种子里只有哪个 profile 的产物，就只对哪个 profile 生效；feature 集不同的依赖（比如不同 workspace 成员统一出来的 feature）仍会重编。
- **别直接搬 target 目录**：带 CMake 的 build script（`transcribe-cpp-sys` 这类）会把绝对路径写进 `CMakeCache.txt`（`CMAKE_CACHEFILE_DIR` 和 `CMAKE_HOME_DIRECTORY`），目录一改名就报 `CMake Error: The current CMakeCache.txt directory ... is different than the directory ... where CMakeCache.txt was created`。光删 `out/` 里的文件没用——cargo 按指纹判断，不会重跑 build script。正确修法是删掉该 crate 的 `<profile>/build/<crate>-*` 和 `<profile>/.fingerprint/<crate>-*`，让它整个重来。同理 `CARGO_HOME` 从符号链接换成真实路径也会让 `CMAKE_HOME_DIRECTORY` 失配。
- **临时文件也在扩展盘**：`TMPDIR` 指向 `$NIA_CACHE_ROOT/tmp`（`~/.zshenv`，交互与非交互 shell 都生效）。
- **测试的临时目录自己会收**：桌面端的用例过去每个都在 `TMPDIR` 下造一份自己的存储（几十 MB）且从不删除，跑一次留下几百个空壳、几十 GB。现在 `apps/zgx/src/test_scratch.rs` 在用例线程结束时把它们带走。新写用例时用 `crate::test_scratch::{dir, spot}` 拿临时路径，别再直接 `std::env::temp_dir()`。跑挂了留下的空壳用 `scripts/clean.sh scratch` 收。
- **Ghostty 的静态库在扩展盘**：桌面端的终端后端是 Ghostty，`zgx-ghostty-sys` 的 build script 用 Zig 0.16 从源码编一个 `libghostty-internal.a`（外加几 GB 的 Zig 缓存）。它缓存在 `ZGX_GHOSTTY_CACHE`（`~/.zshenv` 里指向扩展盘）。**这个缓存不能删**——删了要重新拉 Ghostty 源码再编一遍，几十分钟起步；而且 build script 的 `rerun-if-env-changed` 只看环境变量，缓存被删而环境变量不变时，cargo 不会重跑 build script，最后报的是 `could not find native static library 'ghostty-internal'`（看不出真正原因）。换路径就会触发重建。
- **cargo 的家目录要用真实路径**：`~/.cargo` 是指向 `/Volumes/Data2/.devcache/cargo` 的符号链接，但 `~/.zshenv` 里另外给了 `CARGO_HOME=/Volumes/Data2/.devcache/cargo`——**别把 CARGO_HOME 改回 `~/.cargo`**。crate 的源码路径里一旦带符号链接，那些用 `..` 往上找文件的宏就废了：askama 拿「规范化过的配置路径」和「没规范化的源码路径」算相对步数，拼出一条走错目录的路径，于是 `uniffi_bindgen` 报 `couldn't read \`.../askama.toml\``（文件其实在）。真实路径下相对步数才对得上。代价是换路径后依赖要重编一遍。

## 常用命令

```bash
scripts/dev.sh check nia-client nia-doc        # cargo check --locked -p ... --lib
scripts/dev.sh test nia-doc persistence       # cargo test --locked -p nia-doc --lib persistence
scripts/dev.sh warm nia-engine                 # 预编译测试二进制（新 worktree 第一次）
scripts/dev.sh relay                           # relay/ 的 npm test
scripts/ci/test-core.sh                        # CI 的核心套件（nextest + ci profile），提交前可选
scripts/clean.sh                               # 磁盘体检：worktree、遗留 target、cargo 缓存、测试空壳
scripts/clean.sh all                           # 以上全部（worktree 只删「已合入 main 且干净」的）
```

桌面端（`apps/zgx`，独立 workspace）：

```bash
scripts/dev.sh zgx-check                     # 只做 Rust 类型检查（cargo check --bin nia-zgx）
scripts/dev.sh zgx-check-test                # 连 #[cfg(test)] 里的代码一起检查（改桌面端用例时用）
cd apps/zgx
cargo run --release -- main                  # 起主窗口（~2.5 分钟；只在要看真实 app 时用）
cargo test --bin nia-zgx <过滤>              # 桌面端单测，务必带过滤，别跑全量
cargo test --test '<测试名>'                 # 集成测试点名单个（apps/zgx/tests/*.rs）
```

`cargo test --bin nia-zgx` 全量约 2–3 分钟；`cargo test --test '*'` 会编译所有集成测试文件。改 Luau 不需要重新编 Rust。

Luau 界面测试需要 zgx 的 CLI（`zgx test ui`）：

```bash
REV=$(sed -n 's/^zgx = .*rev = "\([0-9a-f]*\)".*/\1/p' apps/zgx/Cargo.toml)
cargo install --locked --git https://github.com/blankPen/zgx --rev "$REV" \
  zgx-script --bin zgx --features inspect --root ~/zgx-cli
scripts/ci/test-zgx.sh ui ~/zgx-cli/bin/zgx   # 全部 Luau 用例
scripts/ci/test-zgx.sh rust                   # 桌面端单测，已知失败自动跳过
scripts/ci/test-zgx.sh tests                  # 集成测试，已知失败自动跳过
cd apps/zgx && ~/zgx-cli/bin/zgx test ui "<名字过滤>"   # 只跑子集（按用例名过滤）
```

relay 与脚本：

```bash
cd relay && npm test                         # node --test
python3 -m unittest discover -s scripts/tests -p 'test_ci_*.py'   # 需 Python ≥ 3.11（用 tomllib）
```

移动端绑定（提交进仓库，CI 校验不漂移）：

```bash
cargo build --locked -p nia-mobile --lib
cargo build --locked -p nia-mobile --bin uniffi-bindgen --features bindgen
target/debug/uniffi-bindgen generate --library target/debug/libnia_mobile.so \
  --language swift --out-dir <dir>
diff -u apps/ios/Nia/Core/Generated/nia_core.swift <dir>/nia_core.swift
```

重新生成用 `scripts/ios/build-core.sh`（会一并更新 Swift、头文件与 modulemap）。

## 视觉验证（改界面必做）

**任何影响 UI 布局、样式、文案、交互的工单都必须做视觉验证**——包括只改像素的纯样式改动（间距、颜色、圆角、字体、主题 token）、只改一个词的文案、只改悬停/焦点/点击态。动了 `apps/zgx/ui/` 的 Luau、`apps/zgx/src/` 里负责绘制/窗口的 Rust、移动端界面、Markdown/图片渲染，都算。没有截图就不能写「已验证」。

### 最快路径：离屏渲染一张对比图

不需要起引擎、不需要登录、不需要解锁屏幕或录屏权限：`audit_shots` 用 zgx 的 GPU renderer 把 fixture 挂载后离屏画成 PNG（实现：`apps/zgx/src/audit_shots.rs`）。第一次要编 `nia-zgx` 的测试二进制（`scripts/dev.sh` 自动播种依赖；改 Luau 之后不用重编）。

```bash
# 在 worktree 根目录；标签决定输出目录，第三个参数是基分支（出 before）
scripts/dev.sh shots NIA-123 'shell@1200x800|!theme_light' main
# 输出：
#   ignore/shots/NIA-123/before/shell.png   （基分支的 apps/zgx/ui）
#   ignore/shots/NIA-123/after/shell.png    （当前 worktree 的 apps/zgx/ui）
```

- 脚本：`scripts/dev.sh shots <标签> '<AUDIT_SHOTS>' [基分支]`。给了基分支时，它用 `git archive <基分支> apps/zgx/ui` 取一份基分支的 Luau 到临时目录，经 `NIA_ZGX_UI` 用**同一个二进制**再渲一遍 before——两次的渲染器、字体、视口、主题完全一致，只差 UI 代码。
- `AUDIT_SHOTS` 逗号分隔多张，每张的写法（`|` 连接步骤）：
  - `<fixture>`：`apps/zgx/ui/<fixture>_fixture.luau`（如 `shell`、`chat`、`bots`、`composer`）；或直接写 `.luau` 相对 `ui/` 的路径；`gallery:<page>` 是设计系统 workbench（如 `gallery:composer`、`gallery:sidebar`）。
  - `@<宽>x<高>`：视口，默认 `1240x820`；`#<target>`：裁到某个节点；`!<command>`：跑 fixture 的命令（如 `!theme_light`）；`^<target>`：点一下；`*<target>`：悬停；`><键>`：按键；`=<state>:<json>`：设状态；`+<ms>`：等真实时间（网络/动画）；`~<label>`：给输出文件名加后缀。
- 常用环境变量（before/after 必须同一套）：`AUDIT_LIGHT=1` 亮色（不设是暗色）；`AUDIT_SCALE=2`（默认）；`AUDIT_TEXT_LANGUAGE=zh-Hans`（中文用字形）；`AUDIT_WAIT_MS=<ms>`（等网络）；`AUDIT_BACKDROP=#rrggbb`（透明处垫的底色）。例：
  ```bash
  AUDIT_LIGHT=1 AUDIT_TEXT_LANGUAGE=zh-Hans \
    scripts/dev.sh shots NIA-123 'shell@1200x800|!theme_light' main
  ```
- 选场景：找离改动最近的现有 fixture（`ls apps/zgx/ui/*_fixture.luau`）。改主窗口用 `shell`，改会话用 `chat`，改 Bot 工单页用 `bots` / `bots_tab`，改设计系统组件用 `gallery:<page>`。要点击/悬停/等待才能到的状态，把步骤写进 spec；要别的数据就在 fixture 里加（fixture 自己 stub host 调用，不连引擎）。改了一个新页面而基分支没有对应 fixture：before 渲染不出来，见下面「兜底」。
- 输出固定放 `ignore/shots/<标签>/{before,after}/<名字>.png`：在 worktree 里、`/ignore/` 已被 `.gitignore` 忽略，**不要提交截图**；也不要用 `/tmp` 或 `~` 下的路径（聊天回复内嵌图片只读会话工作目录里的文件，且不跟符号链接）。

### 只有离屏画不出来时才用真实窗口

离屏只换 `apps/zgx/ui` 的 Luau；改动在 `apps/zgx/src/` 的 Rust（窗口 chrome、绘制、字体）或必须真实引擎/登录态时，离屏图证明不了，需要真实窗口：

```bash
# 单 fixture 窗口 + devtools（apps/zgx/src/main.rs 的 fixture= 参数）
cd apps/zgx && cargo run --release -- fixture=shell_fixture.luau --inspect
# 另开终端，macOS 才有像素；窗口必须可见、不被遮挡（被遮住不画帧）
~/zgx-cli/bin/zgx inspect snapshot '#target' --out <worktree>/ignore/shots/<标签>/after/x.png
~/zgx-cli/bin/zgx inspect tree   # 以及 state / click / command / wait 等
```

- 真实 app：`scripts/dev-app.sh`（引擎 + app 一起增量构建并起主窗口；dev 引擎端口 **28871**，数据目录 `~/.nia-staging`；发布版端口 28654，别碰）。也可 `cd apps/zgx && cargo run --release -- main`。窗口截图用 `screencapture` / cua-driver，需屏幕解锁和录屏权限。
- `scripts/tauri-capture.sh` 只用于基线审计（校验源码必须等于 pin），**不适用于有改动的 worktree**。
- `zgx inspect` 报 `no app is serving devtools`：app 没带 `--inspect` 或 `ZGX_INSPECT_SOCKET=1` 启动。报没有像素：非 macOS。

### 交付：截图要跟着工单回报让用户直接看到

1. **至少一对同场景、同视口、同主题、同语言的 Before / After**（或与设计稿对照）。真实 Before 拿不到时如实写缺什么，不要拿别的主题/尺寸冒充。
2. **最终回复里直接内嵌图片**，不要只给路径或链接：Nia 的会话回复会把 `![说明](相对路径.png)` 画成图片，路径相对会话工作目录（worktree），只能是 PNG/JPEG/WebP/GIF、≤10MB、在会话目录内且不经符号链接：
   ```markdown
   改前（亮色，1200×800）：
   ![改前：工单列表标题换行](ignore/shots/NIA-123/before/shell.png)
   改后：
   ![改后：标题单行省略](ignore/shots/NIA-123/after/shell.png)
   ```
3. **`result.artifacts`**：在最终回复里把每张图的绝对路径列进 `artifacts:`（worker 不直接调 `bot_ticket_update`，由 Bot 回填工单结果）：
   ```
   artifacts:
   - /…/ignore/shots/NIA-123/before/shell.png
   - /…/ignore/shots/NIA-123/after/shell.png
   ```
4. **`result.summary`**：逐张说明「这张图证明了什么」（例：`改前标题折成两行，改后单行省略；shell 亮/暗色均正常`）。Bot 只把 summary 的前 180 字转给主会话，所以最关键的一句放最前。
5. 只改了行为、界面确实无变化：说明「无视觉变化」及理由，不算跳过视觉验证。

### 常见失败与兜底

| 情况 | 怎么办 |
| --- | --- |
| 无头/无显示器/Linux runner | 离屏 `audit_shots` 仍要 GPU renderer（wgpu）；GPU 初始化失败（CI runner 常见）就截不了，改用有 GPU 的本机或真实窗口。不要写「已验证」。 |
| 字体/尺寸/像素误差 | 只比同一台机器、同一 `AUDIT_SCALE`、同一 `AUDIT_TEXT_LANGUAGE`、同一 fixture 与视口的 before/after；脚本对 before/after 用同一二进制和同一环境。别拿 macOS 和 Linux 的图逐像素比；同一台机器两次渲染也可能有几十个像素的抗锯齿/动画差（自检里 49/3,840,000 px），别拿「逐像素全等」当验收，看目标区域。 |
| 需要登录态/真实数据 | 离屏 fixture 不连引擎、不用登录（host 调用被 stub）；必须真实数据的场景走 `scripts/dev-app.sh`（dev 引擎 28871、`~/.nia-staging`），没有登录/数据就写明卡在哪。 |
| 屏幕锁着 | 离屏截图不受影响；`screencapture` / cua 会失败（`could not create image`），别在锁定期间走真实窗口。 |
| 基分支没有新 fixture | before 渲染失败是预期：只交 after，在 summary 里写明「新增页面，基分支无此场景，缺真实 Before」。 |
| 改动在 `apps/zgx/src` Rust | 脚本只换 Luau，before 仍是旧 Luau + 新 Rust，不能当真实 Before；要么在基分支单独编一份跑同一条 `AUDIT_SHOTS`（成本高），要么如实说明。 |
| `audit_shots: FAILED …` | 看报错：fixture 名/路径错（`ui/<name>_fixture.luau` 是否存在）、target 不存在（用 `zgx inspect tree` 或 `apps/zgx/ui/tests` 里的选择器核对）、脚本报错（stderr 有 `script error`）。 |
| 确实验证不了 | 最终回复写「视觉验证：未完成——原因」，状态按情况写「需要人」或「失败」；**不许跳过还写「已验证」/「已截图」**，也不许伪造或复用旧图。 |

### 自检记录

2026-12-30 在本 worktree 按上面「最快路径」实跑（macOS arm64，`main` 为基分支；本工单只改文档，前后 UI 相同）：

```console
$ scripts/dev.sh shots NIA-85-selfcheck 'shell@1200x800|!theme_light' main
audit_shots: /…/NIA-85-agents-md-visual-verification-pl/ignore/shots/NIA-85-selfcheck/after/shell.png
test audit_shots::audit_shots ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 864 filtered out; finished in 1.45s
audit_shots: /…/NIA-85-agents-md-visual-verification-pl/ignore/shots/NIA-85-selfcheck/before/shell.png
test audit_shots::audit_shots ... ok
test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 864 filtered out; finished in 1.45s
```

产出两张 2400×1600 RGBA PNG（1200×800 @ `AUDIT_SCALE=2`，134 KB）：`ignore/shots/NIA-85-selfcheck/{before,after}/shell.png`。新 worktree 第一次要编 `nia-zgx` 测试二进制（本次十来分钟），编好后每次渲染约 1.5 秒；没有改 Luau 时 before/after 肉眼一致（解码后仅 49/3,840,000 像素有 ≤20 的抗锯齿/动画差）。

## 发布

用户说「发布」时，**不在本地打包**：改版本号 → 打 tag → 推 tag，GitHub Actions 出包（桌面 dmg/zip/installer、Android APK、GitHub Release、npm 上的 `nia-relay`）。

### 版本号三处必须完全一致

| 位置 | 是什么 |
| --- | --- |
| 根 `Cargo.toml` 的 `[workspace.package] version` | app 版本。安装包文件名、macOS bundle 版本、Android `versionName` 都从它来 |
| `relay/package.json` 的 `version` | npm 上 `nia-relay` 的版本（与 app 同号；npm 上有没有这个号，另说，见下） |
| git tag `v<version>` | 触发 `.github/workflows/release.yml` |

三处必须是**同一个数字**。`Cargo.lock`、`apps/zgx/Cargo.lock`、`relay/package-lock.json` 由工具跟上，不要手改。

**版本号同步，发不发看内容**：npm 上的 `nia-relay` 只有 relay 自己的内容变了才发新版本——release.yml 把「要发的包」和「npm 上最新版」逐文件比（`package.json` 的版本号除外），一样就跳过这次发布。所以 npm 上可能**没有**当前这个版本号（`npm view nia-relay versions` 里缺一截），这不是坏了：`npm i -g nia-relay@latest` 装的是最新发布过的那个，功能一样。relay 改了内容，下一次发版就会把它发上去。

一条命令改齐（它会带上两个 Cargo.lock，并检查三处是否真的一致）：

```bash
scripts/release.sh 3.2.0            # 改三处版本 + 两个 Cargo.lock
scripts/release.sh --suggest        # 先看上个 tag 以来有哪些提交、建议哪个版本
```

`scripts/release.sh` 只改文件，不提交、不打 tag、不推送——那几步在下面。

### 下个版本号怎么定

看**上一个 tag 到 HEAD** 的提交（`git log v<上个tag>..HEAD --oneline`），按「用户能感知的影响」分级：

| 级别 | 什么时候 | 例子 |
| --- | --- | --- |
| major `x+1.0.0` | 破坏性：线协议或存储格式不兼容、要迁移已有数据、老参数/老配置被移除 | `crates/proto` 的线上类型不兼容、会话文档格式变化 |
| minor `x.y+1.0` | 新功能：新增代理、模型、设置项、命令，或新的界面能力 | 「新增 xxx」「支持 xxx」 |
| patch `x.y.z+1` | bug 修复与小改动：修 bug、改文案、UI 微调、文档、CI、测试、构建脚本 | **绝大多数提交** |

- 一批提交里既有功能又有修复，取高的那个（有功能就是 minor）。
- 只有文档/CI 改动也走 patch；实在不想发版就别发。
- 拿不准就取 patch。`scripts/release.sh --suggest` 用关键词猜一级，**只作参考**，发之前自己把提交看一遍。

### 发布步骤

```bash
scripts/release.sh 3.2.0                                  # 1. 改齐版本号
git commit -am "Nia: 版本升到 3.2.0"                       # 2. 提交（只含版本号改动）
git tag -a v3.2.0 -m "v3.2.0"                             # 3. 打 tag
git push origin main && git push origin v3.2.0              # 4. 推 tag（这才触发 release.yml）
gh run watch $(gh run list --workflow release.yml --limit 10 --json databaseId,headBranch \
  --jq '[.[] | select(.headBranch == "v3.2.0")][0].databaseId')
```

**tag 推出去就收不回来**：GitHub Release 的产物不可替换，npm 的版本号不可重发。推之前确认：

- 工作区干净、改动都在 `main` 上（`git log origin/main..HEAD` 是空的）。
- 测试过了：`scripts/dev.sh affected` + 相关套件；`scripts/ci/test-core.sh` 是 CI 的口径。
- 版本号三处一致（`scripts/release.sh` 改的）。

发完核对：GitHub Release 页面有桌面产物与 APK；`latest.txt` 与 `manifest.json` 的版本对得上；npm 上 `nia-relay` 的版本是它（relay 内容变了才有；`npm view nia-relay versions`）。

### GitCode 镜像

GitHub Release 发出去后，`release.yml` 的 `gitcode` job 会把**同一批附件**复制到 GitCode 上的同名 release（`2401_85238660/Nia`，国内用户从那边下载）。它需要仓库 secret `GITCODE_TOKEN`（GitCode 私人令牌）；**没配就跳过这一步**，GitHub 那边的发布不受影响。要换镜像仓库路径，用仓库变量 `GITCODE_REPO`。

- 脚本：`scripts/gitcode-release.sh`（幂等——release 已在就不重建，附件已在就跳过，失败后重跑安全）。
- 镜像的 tag 落后于 GitHub 时会等 5 分钟（`--wait-tag`）；还没有就用 `target_commitish` 让 GitCode 建 tag，失败会说明是「镜像没同步」还是「权限不够」。
- 上传完会复核附件的大小与 SHA-256，对不上就算失败——传一半的 release 比没有更糟。
- **GitCode 的读接口不都回 200**：`GET /repos/{repo}/tags` 实测是 201 Created（AtomGit 系 API 的老规矩）。脚本里「成功」一律按 2xx 判，只认 200 会在第一步就退出，release 和附件一个都传不出去。
- **tag 推出去就改不动，脚本修好后没法靠重发 tag 生效**（tag 指向旧 commit）。补发用 `.github/workflows/gitcode-mirror.yml`：手动触发（workflow_dispatch）填 tag，它从 GitHub Release 下载附件再传一遍。要在默认分支上才能触发，所以脚本得先合进 main。

### 别的版本号

- **Android**：`versionName` 来自 workspace 版本；`versionCode` 由 release.yml 从版本号推出来（`10000000 + major*100000 + minor*1000 + patch`），不用手改。
- **iOS**：`apps/ios/Nia.xcodeproj` 里的 `MARKETING_VERSION` 是另一条线（现在 1.0.2），只在发 TestFlight 时改，不跟 app 的版本号走。
- **relay 的历史版本**：`relay/DEPLOY.md` 记着老版本的行为变化（配对码那次改动尤其要注意升级顺序）。relay 代码没改也要照改版本号——版本号必须与 app 一致；npm 上则不一定要有这个号（内容没变就跳过发布）。

## 提交信息

仓库的提交信息是**中文的**：一条「范围 + 动宾短语」，底下几段中文说明为什么这么做。照着这个格式写，历史上就是这么写的。

### 主题行

```
<范围>：<动宾结构的一句话，说清做了什么>
```

- **不用** `feat:` / `fix:` / `chore:` 这类英文类型前缀 —— 本仓库一律不用。
- 主题行 **≤ 30 个汉字**，不写句号，不写「修复了」「更新了」这类空话。
- 英文标识符（relay、scope、Bot、MCP、SOUL.md、`crates/proto`）**保持原样**，不翻译、不加引号。
- 范围词**从下面这张表里挑一个**，不要自造同义词（历史上 `界面`/`桌面端`/`页面`、`relay`/`Relay`/`中继` 混着用，读起来像不同的东西）。

| 范围 | 用在什么时候 |
| --- | --- |
| 界面 | `apps/zgx/ui` 里的 Luau：页面、组件、交互、视觉 |
| 桌面端 | `apps/zgx` 的 Rust：窗口、引擎接入、构建脚本 |
| 引擎 | `crates/engine` |
| 客户端 | `crates/client` |
| 协议 | `crates/proto`（线上类型） |
| 文档层 | `crates/doc`：会话文档、账本、registry |
| 同步 | `crates/sync` |
| 移动端 | `crates/mobile`、`apps/ios`、`apps/android` |
| relay | `relay/` 目录 |
| harness | `crates/harness`：各家代理的适配 |
| MCP | `crates/mcp` |
| 配对 | 配对码、加组、退组、重连 |
| 会话 | 会话的生命周期、标题、标签、标签页 |
| 项目 | 项目、工作区、仓库的绑定与扫描 |
| 认证 | 登录、登出、凭据、组密钥 |
| 记忆 | 记忆与知识 |
| 发布 | 发版流程、产物打包 |
| CI | 流水线与 `scripts/ci/` |
| 文档 | 仓库文档（`AGENTS.md`、`docs/`） |
| Nia | **全仓库级**的事：全面改名、依赖 bump、仓库杂项。别的提交不要用 |

一个提交同时动了好几层：挑**主要那层**当范围，其余写进正文。

### 正文

正文是**中文短段落**，不是 bullet 清单（`git log` 里读起来是一段一段的，这是仓库的习惯）。三段以内：

1. **为什么做** —— 背景、触发的问题、为什么值得改。
2. **怎么做** —— 关键决定与落点，带上文件路径（`crates/doc/src/registry.rs` 这样）。
3. **可选：取舍与已知限制** —— 有什么没做、有什么坑、留给以后的是什么。

有取舍就写出来，别把「没做的部分」藏起来。

### 拆分

- **一个提交一件事**。界面 + 引擎 + 文档三件事，就分三个提交。
- 按任务切分的（比如 Bot 一期的 T1–T12），主题里带上任务号：`Bot：一期 T1 crates/bot 骨架与状态机`。
- 「先改坏再改好」的两步要**分两个提交**，不要凑成一个。

### 特殊提交

- **版本号**：`Nia: 版本升到 X.Y.Z` —— 由 `scripts/release.sh` 那条流程产出，不要手写。
- **合并提交**由 GitHub 生成，**不要手写** `Merge pull request …`。
- **依赖 bump**：`Nia: bump zgx rev：<为什么>`；rev 一变桌面端要全量重编，PR 描述里写清这一点。
- **破坏性改动**（线上协议、存储格式）：正文第一句写「破坏性：」，紧接着写迁移方式。

### PR

- PR 标题与主题行同一风格：`<范围>：<一句话>`。
- PR 描述写三块：改了什么、为什么、怎么验证。

### 提交前自检

- 主题行有范围词吗？在上面那张表里吗？
- 主题行是不是一句话就说清「做了什么」？
- 正文讲清「为什么」了吗？取舍写出来了吗？
- 这一个提交里是不是只做了一件事？

## 架构要点

- **进程模型**：桌面 app **不链接引擎**，通过 localhost IPC（发布版 28654 / 开发版 28871）连一个 detached 的后台引擎。关掉 app 不停引擎，引擎空闲后自己退出。`crates/launch`、`apps/zgx/src/engine/manager.rs`。
- **认证与工作区是两个状态机**：`AuthState`（`SignedOut`/`NeedsOrganization`/`SignedIn`，会变）与 `WorkspaceScope`（`Local`/`Synced`/`Development`，引擎启动时定下，不再变）。引擎不会因为登录状态变化就换存储库或挂上在线传输。
- **存储**：`~/.nia`（Windows `%LOCALAPPDATA%\Nia`）。**一台安装一个稳定工作区 `workspace/`**，Local 与配对（Synced）共用它，relay 的 group id 只做路由、不进路径（`docs/adr/0003-one-stable-local-workspace.md`）；旧布局 `profiles/local`、`orgs/{org}/{user}`、`groups/<group>/<device>` 在首次打开前被复制进来，旧树保留。会话文档是 Loro CRDT（`crates/doc`）+ SQLite，跨设备同步在 `crates/sync`。registry 的私有字段（标题、路径、预览等）**本地存明文**，只在 push 上线时 seal、收到远端行时 open；跨端摘要 `digestV2` 不覆盖这些值。
- **协议与文档**：`crates/proto` 是线上类型（引擎与客户端共享）；`crates/doc` 是会话文档与命令载荷。设备间经 relay 传密文。
- **harness**：`crates/harness` 包装各家代理（Claude Code、Codex、Cursor、Devin、OpenCode、Grok、Hermes、Pi、Antigravity、Muse、Fx、Mock），用它们各自的 MCP / ACP / CLI 协议驱动。
- **`crates/mcp`**：Nia 反过来给代理的 MCP server —— 代理用它开子会话、看设备、发远程命令。
- **Bot 定时任务**：用户可以让 Bot 创建周期性任务，到点在独立会话里执行，结果以 `[定时任务回报]` 轻量提示回到主会话；到点触发不构成用户授权，不能合并、审批、取消工单等。边界与入口见 `docs/bot-scheduled-tasks.md`。
- **移动端**：`crates/mobile` 定义 UniFFI，Swift（UIKit）与 Kotlin（Compose）只负责画界面与手势；Rust 那边做同步、文本排版、虚拟化、终端模拟。手机上不跑代理。
- **relay**（`relay/`，Node）：只做传输，**从不持有私钥、群组密钥或配对码**。配对是 6 位匹配码：relay 只存 `HMAC(pepper, PBKDF2(code, salt))` 校验值，pepper 是 relay 自己的密钥、不在库里（所以库被整个拿走也枚举不出码），拿到正确配对码就算获准，没有批准步骤；群组密钥由两台设备 X25519 + HKDF 自行协商（域分隔 `nia/pair-group/v1`），后来加入的设备由成员用 AES-256-GCM 包装后经 relay 转交。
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
