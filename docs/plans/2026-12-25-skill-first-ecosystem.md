# 技能与扩展生态：skill-first 架构与 `nia` 执行总线

本文对照 Alma 的 skill-first 做法（内置工具保持极小、52 个 bundled skills 通过 `bin/alma` CLI 执行、新增能力 = 写 skill 不改工具 schema），给出 Nia 的技能分发、发现、安装与执行总线设计。姊妹篇：[自动化与个人助理](./2026-12-25-automation-personal-assistant.md)、[统一的 Needs you 模型](./2026-12-25-unified-needs-you.md)。

## 现状与缺口

Nia 已经具备「技能是一等公民」的底子，但缺分发与管理这一层：

| 已有 | 锚点 |
| --- | --- |
| 多来源技能发现：按 harness 列项目根（`.agents/skills`、`.claude/skills`、`.codex/skills`、`.cursor/skills`…）与全局根（`~/.claude/skills`、`~/.codex/skills`…），项目覆盖全局按名字去重 | [crates/harness/src/skills.rs](../../crates/harness/src/skills.rs) `discover_at` / `scan_root`，条目与深度有预算 `MAX_DISCOVERY_ENTRIES = 4096` |
| 引擎侧目录聚合与缓存：`ComposerCatalog { harness, chatId?, spaceId?, path?, force? }`，RPC `LIST_SKILLS` / `LIST_COMMANDS` / `COMPOSER_CATALOG` | [crates/engine/src/composer_catalogs.rs](../../crates/engine/src/composer_catalogs.rs) |
| 无状态命令行执行通道：`nia tool list / schema / call`，通过 agent shell 里的 `NIA_RUN_FILE` 或 `NIA_MCP_URL` + token 调回引擎，不依赖长期进程 | [crates/cli/src/lib.rs](../../crates/cli/src/lib.rs) `Tool`、[crates/mcp/src/cli.rs](../../crates/mcp/src/cli.rs) `run_tool_command`、`crates/proto/src/agent.rs` 的 `RUN_FILE_ENV` / `URL_ENV` / `TOKEN_ENV` |
| 给代理注入的环境：`NIA_MCP_URL`、`NIA_RUN_FILE`、`NIA_CHAT_ID`、`NIA_BOT_ID`、`NIA_BOT_FRONTDESK` 等 | [crates/proto/src/agent.rs](../../crates/proto/src/agent.rs) |
| 插件与模板：`nia plugin`（签名的 `.nia-plugin`）、`nia template` | `crates/cli/src/lib.rs` `Plugin` / `Template` |

缺口：

1. **没有内置技能库**。用户装好 Nia 之后，Claude/Codex 的能力全靠各家自己的技能；Nia 自己的功能（Bot 工单、自动化、Today、记忆、跨设备派活）需要用户手写 skill 才能被代理用起来。
2. **没有技能管理**。没有安装、更新、删除、启停、来源记录、校验；仓库根出现 `skills-lock.json`（`{"skills":{name:{computedHash,source,sourceType}},"version":2}`）是自己开发时用外部 skills CLI 装的，不是产品能力。
3. **CLI 不是完整总线**。`nia tool call` 能调 MCP 工具，但 Bot/自动化/通知/技能本身没有 `nia <area> ...` 子命令，技能里只能写 MCP 工具名或裸 RPC，模型容易被工具表牵着走。
4. **工具表没有纪律**。MCP 工具（`crates/mcp/src/tools.rs`）持续增长，每次新增都进每个代理的 schema；Bot 精简模式（`bot_home_tools()`）又要单独维护一份子集。
5. **内置技能与代理原生技能目录没有桥**。多数代理只认自己目录或 `~/.agents/skills`，Nia 管理的技能缺少被它们看见的路径。

## 原则

1. **工具表是稀缺资源，技能不是**。新增用户可见能力的第一选择是「`nia` 子命令 + 一份 `SKILL.md`」；只有需要模型在对话里动态发现状态、且有结构化参数校验的场景才进 MCP 工具表。评审新 MCP 工具时先问：能不能写成 `nia xxx` + skill。
2. **`nia` 是唯一执行总线**。技能正文里只出现 `nia ...` 命令，不写内部 RPC 方法名、不写端口、不写 token；拿到什么样的 `NIA_*` 环境由引擎注入，代理无感。
3. **技能就是普通文件**。`<name>/SKILL.md` + 可选 `scripts/`、`assets/`，沿用 Agent Skills / Claude Code / Codex 的目录形态，外部技能零转换可用；Nia 只多加一个可选的 `nia-skill.json` 清单。
4. **Nia 只投影不改写**。内置与安装的技能放在 Nia 自己的根下；让外部代理看见靠**只增不改的符号链接投影**到 `~/.agents/skills/`，从不覆盖用户已有同名技能，创建的链接记在账本里以便安全回收。
5. **信任分级，安装要确认**。技能正文会进入模型提示词、脚本会以代理权限运行——外部来源必须用户显式确认安装，界面上写清来源与哈希；不自动从网络更新。

## 分层结构

```
crates/skills/                        新 crate：技能包与切换
  bundled/<name>/SKILL.md             内置技能源文件（进二进制）
  manifest.rs                         skills.lock（名称/版本/描述/sha256/allowlist）
  frontmatter.rs                      YAML 头解析、校验
  overlay.rs                          在发现根上叠加「有效技能视图」与优先级
crates/engine/src/skills.rs           新：引擎侧管理（安装/更新/启停/投影/缓存失效）
crates/cli/src/…                      Skill 子命令 + 各域子命令（总线）
crates/proto/src/skills.rs            新：SkillInfo / SkillSource / SkillTrust / SkillLock
crates/harness/src/skills.rs          现有发现逻辑接入 Nia 根
crates/engine/src/composer_catalogs.rs 目录输出换成带来源信息的视图
```

## 技能目录与优先级

Nia 管理的根：`~/.nia/skills/`（与 `workspace/` 并列，跨工作区共享，属于本机用户）。

```
~/.nia/skills/
  bundled/<name>/          从二进制释放的内置技能，只读；版本随 app 版本
  installed/<name>/        用户安装的技能
  ledger.sqlite3           安装记录、哈希、启停、投影链接
```

解析顺序（低 → 高，高覆盖低同名）：

| 层 | 位置 | 来源标记 `SkillSource` | 信任 `SkillTrust` |
| --- | --- | --- | --- |
| 内置 | `~/.nia/skills/bundled/`（二进制内嵌） | `Bundled` | `Trusted` |
| 已安装 | `~/.nia/skills/installed/` | `Installed { source, pinned_commit }` | `Verified`（哈希吻合）/ `Modified`（本地改过） |
| 用户全局 | 现有 `~/.claude/skills`、`~/.codex/skills`、`~/.agents/skills`… | `UserGlobal { root }` | `User` |
| 项目 | 现有项目根 `.agents/skills`、`.claude/skills`…（沿目录向上到 worktree 根） | `Project { root }` | `Project` |

规则：

- 与 `discover_at` 现有语义一致：项目覆盖全局、同名只留一个获胜者；被覆盖的条目在管理界面列为 `shadowed_by`，在代理眼里不可见（避免模型看到两个同名技能）。
- **投影**：启用中的 `bundled` 与 `installed` 技能，若 `~/.agents/skills/<name>` 不存在，则创建指向 `~/.nia/skills/<layer>/<name>` 的符号链接；已存在（用户自己的或别处装的）则跳过并不覆盖，该技能只在 Nia 自己扫描的根里可见。`ledger.sqlite3` 的 `overlay_links(name, target, created_at)` 记住每一个 Nia 建的链接；删除技能、停用、卸载时只删账本里记录且仍指向 Nia 根的链接。设置里可用「让其他代理也能看到 Nia 技能」开关（默认开）。
- Nia 自己的发现（`crates/harness/src/skills.rs`）把 `~/.nia/skills/{bundled,installed}` 作为全局根加入，位置在用户全局根之后、项目根之前；对已有 harness 的类型化技能目录（Claude Code 等由 harness 自己列出）不重复注入，靠投影生效。
- 改名/删除内置技能视为破坏性变更：保留一个版本的同名占位 `SKILL.md`，正文只写「此技能已更名为 X，请改用 `nia skill show X`」，避免旧会话/旧提示词找不到。

## 技能包格式

`SKILL.md` 沿用 Agent Skills 的 YAML 头，Nia 只约定几个可选键：

```yaml
---
name: nia-automation
description: 创建、查看与排错 Nia 自动化（定时任务、心跳、Webhook）。当用户要定时做某件事、定期检查、外部事件触发任务时使用。
version: 1.0.0
disable-model-invocation: false      # true = 只在用户显式 /名字 时注入
allowed-tools: "Bash(nia *)"         # 仅提示；真实权限仍由 Nia 策略与 harness 执行
metadata:
  nia:
    always-inject: false             # 仅 Bot 主会话/精简模式索引强制包含
    min-nia: "3.19.0"
    tags: [automation]
---
正文：什么时候用、`nia automation ...` 的命令示例、常见错误与退出码。
```

- `name` 必须与目录名一致、小写短横线、≤ 64 字符；`description` ≤ 1024 字符，索引里截断到 140 字符；正文建议 ≤ 500 行（超出要求拆分并用相对路径引用 `references/`，实现渐进披露）。
- `nia-skill.json`（可选）：`{ version, requires: { nia }, permissions: ["network"?], files }`——仅用于安装校验与界面展示，不赋予任何权限。
- `nia skill doctor` 校验：frontmatter 必填项、重名、坏链接、超大正文、正文里出现硬编码 token/内网地址的告警。

## 内置技能（首批）

不求数量对齐 Alma 的 52 个，先把 Nia 自己的功能面变成模型可用的能力，全部走 `nia` 命令：

| 技能 | 做什么 | 依赖的命令 |
| --- | --- | --- |
| `nia-guide` | Nia 是什么、能干什么、环境变量在哪、怎么找更多能力 | `nia status`、`nia skill list` |
| `nia-automation` | 建定时任务 / 心跳 / Webhook，查运行历史与排错 | `nia automation …`、`nia webhook …`、`nia heartbeat …`（见姊妹篇） |
| `nia-tickets` | Bot 工单：开单、更新、回答、催办、看板 | `nia bot ticket …`（包装现有 `bot_*` MCP 工具） |
| `nia-today` | 今天需要你 / 进行中 / 已完成 / 安静项 | `nia today --json` |
| `nia-devices` | 列出设备与在线状态，跨设备开会话、发消息、等任务 | `nia device …`、`nia chat …`（包装现有 `list_devices` / `create_chat` / `wait_on_background`） |
| `nia-notify` | 给用户发一条明确的通知（不打断式） | `nia notify send --title … --body …` |
| `nia-memory` | 记录/回顾工作区笔记与 Bot 记忆 | `nia memory remember …`、`nia memory list` |
| `nia-skills` | 查、装、更新、停用技能 | `nia skill …` |
| `nia-daily-report` | 汇总今天完成的会话/工单/自动化运行成一份报告 | `nia today --json`、`nia automation runs --json` |
| `nia-send-file` | 把工作区里的文件发到会话附件或渠道 | `nia chat attach …`、`nia channel send …` |

后续按「用户抱怨模型不会做 X」增补，每加一个先问是不是该改 `nia` 子命令文档而不是加技能。

## `nia` 执行总线

### 代理怎么拿到 `nia`

引擎启动会话时已注入 `NIA_*` 环境变量（`crates/proto/src/agent.rs`）。新增两件事：

1. **PATH 注入**：引擎在自己的缓存目录准备 `bin/nia`（指向当前 `nia` 可执行文件的符号链接，或打包时为内置副本），启动 harness 子进程时把该目录前置到 `PATH`。agent shell 里直接敲 `nia` 即可用，不必知道安装路径。新增常量 `NIA_BIN_ENV`（`nia` 绝对路径）供脚本保险使用。
2. **上下文自识别**：`nia` 子命令读取现有环境——有 `NIA_RUN_FILE` 走运行文件，有 `NIA_MCP_URL`+token 走回环 RPC，`NIA_CHAT_ID` 决定「当前会话」缺省值，`NIA_BOT_ID` 决定 Bot 上下文缺省值。用户在普通终端里运行（没有 `NIA_*`）时，走默认引擎地址（开发版/发布版端口发现逻辑沿用 `crates/launch`），仍可用 `--chat`、`--bot` 显式指定。

### 输出契约（供模型消费）

- stdout 只放结果；`--json` 时是一行完整 JSON（数组或对象，字段稳定），进度与日志一律 stderr。
- 退出码稳定：`0` 成功；`2` 参数错误（附 `usage:` 行）；`3` 未找到；`4` 冲突或已处理；`5` 权限/策略拒绝；`6` 引擎不可达。技能正文按这些码写排错分支。
- 每个子命令 `--help` 自描述，`nia <area> --help` 列出该域全部子命令；`nia --json-schema`? 不做，保持帮助文本足够写进技能。
- 写操作（建自动化、改策略、发渠道消息）支持 `--dry-run` 返回将要做的变更，供 `Ask` 策略预览与测试。

### 子命令分组

| 域 | 命令 | 说明 |
| --- | --- | --- |
| 技能 | `nia skill list\|show\|search\|install\|remove\|update\|enable\|disable\|doctor\|which\|export` | 管理端见下 |
| 自动化 | `nia automation …`、`nia webhook …`、`nia heartbeat …`、`nia today`、`nia approval …` | 姊妹篇定义 |
| Bot | `nia bot ticket create\|list\|get\|update\|answer\|steer`、`nia bot memory remember\|list`、`nia bot policy show\|set` | 现有 `bot_*` MCP 工具的 CLI 外壳（`nia tool call` 的稳定包装） |
| 会话 | `nia chat list\|show\|create\|send\|wait\|attach\|interrupt` | 现有通用 MCP 工具的包装；`wait` 对应 `wait_for_turn` / `wait_on_background` |
| 设备 | `nia device list` | `list_devices` 包装 |
| 通知 | `nia notify send` | 经引擎发一条显式通知（`Ping::Attention` 同类，受用户通知偏好约束） |
| 记忆 | `nia memory remember\|list\|review` | 工作区笔记文件 + Bot 记忆候选 |
| 通用 | `nia tool list\|schema\|call` | 保持不变，作为兜底 |

实现方式：各域子命令是 `crates/mcp/src/cli.rs` 里工具调用的薄封装——组装参数、调引擎、按输出契约渲染；不新增第二套传输。`nia bot policy set` 之类的「策略」类命令在 Bot 上下文中受三态动作权限约束（`Ask` → 返回 `5` 并提示审批卡已发出）。

## 技能管理

### 安装来源

- `npm` 风格注册表（默认 skills.sh 兼容索引，可配镜像）：`nia skill install <name>`；
- Git：`nia skill install github:owner/repo`（可带 `#path`、`--rev <sha>`）；
- 任意 URL 指向 zip/tar 或单个 `SKILL.md`；
- 本地目录：`nia skill install ./path`（开发态；记录为 `sourceType: local`，不复制就注册引用，或 `--copy` 复制）。

安装流程：下载/读取 → 校验结构（`SKILL.md` 必填、name 合法、大小上限 1 MiB、文件数上限 200、拒绝路径穿越与符号链接逃逸）→ 计算内容哈希（按相对路径排序、对 `路径\0内容` 累加 SHA-256）→ 写 `~/.nia/skills/installed/<name>/` → 写账本 → 刷新投影 → 发变更事件让 `ComposerCatalogs` 缓存失效并 `force` 重拉。

### 账本与锁文件

- `ledger.sqlite3`（本机）：`installed(name PRIMARY KEY, source, source_type, rev, computed_hash, installed_at, updated_at, enabled, trust)` 与 `overlay_links(name PRIMARY KEY, target, created_at)`。
- 锁文件兼容仓库里已经存在的 `skills-lock.json` v2 形状：`{ "skills": { "<name>": { "computedHash", "source", "sourceType" } }, "version": 2 }`。项目里存在该文件时，`nia skill list` 把它作为「项目锁」展示并与实际 `project` 根条目比对，哈希不符标 `drifted`（只提示，不改项目文件）。Nia 自己不写项目锁，也不写 `~/.agents/skills`。
- `nia skill update`：按记录的 source 重取，哈希变化则替换并更新账本；`--all` 逐个列变更与确认；网络不可用或源消失只报告，不删已装内容。自动更新默认关，设置里可开「每周检查更新」只发通知不自动装。

### 扩散到代理与界面

- 投影规则见「技能目录与优先级」；`nia skill which <name>` 打印获胜路径、来源层、被谁覆盖。
- 引擎 RPC（`crates/rpc/src/lib.rs` 新常量，能力位 `skills-v1`）：
  - 现有 `LIST_SKILLS` / `COMPOSER_CATALOG` 的返回在 `Skill` 结构上加法扩展：`source`, `version`, `enabled`, `trust`, `shadowed_by`, `shadowed`, `description_full`。旧客户端忽略新字段。
  - 新方法：`LIST_MANAGED_SKILLS`（管理页用，含 bundled 与 shadowed 项）、`INSTALL_SKILL`、`REMOVE_SKILL`、`SET_SKILL_ENABLED`、`UPDATE_SKILLS`（检查/执行）、`SEARCH_SKILLS`（网络请求放引擎做，统一超时与代理设置）、`REVEAL_SKILL`（在文件管理器打开路径）。
  - 变更后引擎主动失效 `ComposerCatalogs` 缓存并以 `force: true` 推送给打开中的会话，`/` 菜单即时更新。
- 桌面设置 → 技能（`apps/zgx/ui/screens/settings/skills.luau`）：三段列表——已安装、内置、项目检测到的（只读 + 「安装到本机」）；每行显示来源徽标、版本、信任状态（`Verified` / `Modified` / `Project` / `User`）、开关、在文件管理器打开；顶部搜索与安装输入框（支持粘贴 Git 地址或本地路径），安装前弹确认框列出来源、文件数、总大小与哈希前 12 位。`always-inject` 的技能带固定徽标。
- 输入框 `/` 菜单与 `crates/proto` 的 `Skill` 视图同步：来源图标 + 名称；`shadowed` 不出现在候选里。
- Bot 精简模式：现在 `slim_claude` 关闭技能与额外 MCP，这是有意的隔离。保留隔离，但把 `nia-guide` 的核心（可用命令清单）以系统提示词段落形式注入（`crates/engine/src/bot/prompt.rs`），并在工具授权层允许 `nia` 的 bot 域子命令；不在精简模式加载任意第三方技能。

## 升级、迁移与对历史的影响

| 项 | 升级时 | 旧端 / 回滚 | 历史数据 |
| --- | --- | --- | --- |
| `~/.nia/skills/` | 引擎/桌面首次启动按当前 app 版本释放内置技能到 `bundled/`（版本标记写在目录内 `.nia-bundled-version`，版本变化才覆盖重写；用户改过的内置文件被覆盖，因为内置不可改，界面提示去 `installed/` 或项目里覆盖同名） | 旧引擎不读此目录；已投影到 `~/.agents/skills/` 的符号链接仍是指向普通文件的链接，旧引擎与其它代理照常可读，无坏链 | 全新目录 |
| `~/.agents/skills/` 投影 | 只为「当前不存在」的名字建链接，记录在账本；**从不覆盖**用户已有文件/链接/目录 | 回滚后旧版本不认识这些链接，但它们只是静态技能目录，被当作普通的 `.agents` 共享技能，无害；要清理需回到新版本或手动删 | 用户原有技能零改动、优先级不变 |
| 现有发现逻辑 `crates/harness/src/skills.rs` | 增加 Nia 根到全局层（在用户全局之后、项目之前）；现有根、顺序、去重、预算语义不变；预算按根分配仍先项目后全局 | 旧引擎发现的技能集合与今天完全一致 | 已有会话的 composer 目录不变（新增只在 Nia 根里有内容时） |
| `ComposerCatalogs` 缓存 | 技能变更事件触发失效；缓存键结构不变 | 旧缓存由旧引擎读取，键兼容 | 无持久数据 |
| proto `Skill` | 加法字段带 serde 默认；新枚举 `SkillSource`/`SkillTrust` 带 `#[serde(other)] Unknown` | 旧客户端忽略新字段，图标与来源不显示 | — |
| RPC 与能力位 | 新方法仅当两端都声明 `skills-v1` 才被调用；旧引擎不声明 → 新界面隐藏管理操作，只显示发现列表 | 旧客户端看不到技能设置页 | — |
| `skills-lock.json`（仓库根与项目里） | 只读识别，不迁移、不改写；格式版本化（v2 兼容，未知版本忽略） | 原样留在仓库 | 项目内既有技能与锁文件零改动 |
| Bot 精简模式提示词 | 增加一段固定命令清单；`--system-prompt-snapshot` 逻辑不变 | 旧引擎不注入 | 旧 Bot 会话下次冷启动生效；已保存的提示词快照不追溯 |
| 不新增 MCP 工具 | 现有 `bot_*` 与通用工具表不变；新能力只在 CLI 侧 | 旧引擎的 MCP 工具表照旧 | — |

不需要动 relay，不需要迁移任何 SQLite 旧表（`ledger.sqlite3` 是新建的、`CREATE TABLE IF NOT EXISTS`）。回滚顺序：客户端 → 引擎（或仅引擎，投影链接与技能文件保留，仍可被其它代理使用）。

## 安全

- **提示词注入面**：第三方技能的 `SKILL.md` 会进入模型上下文。安装确认必须展示来源与哈希；`SkillTrust::Verified` 的文件若哈希漂移降为 `Modified` 并在界面与 `nia skill doctor` 里告警；`description` 中可疑指令（如「ignore previous instructions」）在 `doctor` 里给出提示但仍由用户判断。
- **`allowed-tools` 不是授权**：只是给模型的提示，真正的权限由 Nia 动作策略（三态权限 / `BotPolicy.access` / 沙箱）与 harness 自身审批执行。
- **安装校验**：拒绝绝对路径、`..`、符号链接出包目录、超过大小/文件数上限、非法 UTF-8 的包；解压时不保留可执行位以外的特殊位。
- **网络**：搜索/安装/更新都由引擎发起、走系统代理设置、有超时与大小上限；技能正文不可触发静默安装。
- **与插件系统的边界**：`.nia-plugin`（`nia plugin`）是签名、受控、可执行的特权扩展；技能是纯提示词 + 普通脚本，不做签名要求、不提供特权接口。需要新系统权限的能力做成插件或 `nia` 子命令，不是技能。

## 测试与验收

`crates/skills` 单测（`scripts/dev.sh test skills`）：

- frontmatter 解析：必填缺失、`name` 与目录不符、非法字符、未知键忽略、`description` 截断。
- 内容哈希：相同内容不同路径一致、文件增删改敏感、顺序无关。
- 叠加视图：builtin/installed/user/project 同名覆盖顺序、`shadowed_by` 正确、`disable-model-invocation` 不进模型索引。
- 安装校验：拒绝 `../`、符号链接逃逸、超限体积/文件数、非法包；哈希漂移检测。
- 投影：不覆盖已存在用户文件；只删自己账本里的链接；目标被用户替换后不移除。

引擎集成（`scripts/dev.sh bin skills_...`）：

- 启动释放内置技能 → `LIST_SKILLS` 中出现且来源为 `Bundled` → `ComposerCatalog` 返回且缓存命中；安装/停用后下一次拉取 `force` 生效。
- 安装本地目录技能 → 账本记录 → 投影出现 → 删除后链接被回收、用户同名文件安安稳稳。
- 模拟发现根里已有用户同名技能：内置被 `shadowed_by`、不建链接、无覆盖。
- agent shell 环境里 `nia skill list --json` 可跑通（PATH 注入 + `NIA_RUN_FILE`）；退出码矩阵。
- Bot 精简模式会话的系统提示词包含命令清单；工具授权允许 `nia` bot 域命令、拒绝其它。

界面：`scripts/dev.sh ui skills` 新 fixture（英文 locale），覆盖列表三段、安装确认框、来源徽标、停用后 `/` 菜单刷新。

## 分阶段实施

| 阶段 | 内容 | 产出 |
| --- | --- | --- |
| P0 总线与内置技能 | `nia` 域子命令（skill/bot/chat/device/notify/today 的 CLI 外壳）、PATH 注入、stdlib 首批 4 个内置技能（`nia-guide`、`nia-tickets`、`nia-devices`、`nia-notify`）、`crates/skills` 释放与发现根接入 | 代理在会话里能敲 `nia ...`，模型知道有哪些命令 |
| P1 管理面 | 账本、投影、`skills-v1` RPC、设置页、`/` 菜单来源标注、`nia skill` 全套子命令 | 用户能装、停、删、诊断技能 |
| P2 生态接入 | 注册表/搜索/更新、Git 与 URL 安装、信任分级与漂移检测、`skills-lock.json` 只读识别 | 第三方技能进得来、管得住 |
| P3 扩展 | Bot 精简模式命令清单注入、更多内置技能（自动化、memory、daily-report、send-file）、按需的跨设备技能清单同步 | 自动化篇与个人助理篇的能力以技能形态暴露给模型 |

P0 不依赖其它两篇；P3 的 `nia automation` 技能随自动化篇 P0 一起上。

## 风险与取舍

- **投影的副作用**：写入 `~/.agents/skills/` 会影响同机其它代理（Codex、Cursor 等也会看到 Nia 内置技能）。这是有意的「一份技能多家用」，但必须可关、可回收，且永不覆盖用户文件；账本是唯一回收依据。
- **预算**：技能索引在模型上下文里占 token。除 `always-inject` 外，索引只放名称 + 一行描述，正文靠 harness 原生渐进加载或显式 `nia skill show`；内置技能正文保持精简。
- **技能与工具表的边界会漂移**：用评审规则和 `nia tools` 清单的变更记录约束；每季度审计一次 MCP 工具表，能下沉到 CLI 的迁移并把对应 skill 补上。
- **不做**：不做技能市场运营后台、不做付费/签名技能（签名留给插件）、不做技能内代码沙箱（沿用代理现有沙箱与动作策略）、不做自动更新默认开启。
