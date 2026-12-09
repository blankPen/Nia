# Bot 一期：桌面端手工走查清单

一期验收脚本（`docs/plans/2026-12-09-phase1-bot-core.md` §0.3）里需要眼睛的那一段。
每一步写清楚**点什么**、**期望看到什么**、**不对时看哪儿**。

## 0. 起 dev 版

```bash
cd apps/zgx
env NIA_DATA_DIR=/Users/pz/.nia NIA_IPC_PORT=28654 NIA_CACHE_ROOT=/Volumes/Data2/nia-cache \
  NIA_MANAGED_ENGINE=1 NIA_VERSION=3.4.0 NIA_APP_VERSION=3.4.0 \
  NIA_EDGE_URL=http://49.235.61.172:27641 \
  ./target/release/nia-zgx main
```

- app 自己起引擎：`target/debug/nia-engine`，端口 28871，数据目录 `~/.nia-staging`。
- **Bot 的数据在 `~/.nia-staging/profiles/local/`**（`bots.sqlite3` 账本 + `bots/<folder>/` 目录），不在 `~/.nia`。
- 引擎日志：`~/.nia-staging/logs/nia-engine.log`。

### 走查用的二进制（2026-12-10 01:50 时的 dev 实例）

| 二进制 | 构建时间 | 备注 |
| --- | --- | --- |
| `apps/zgx/target/release/nia-zgx` | 01:43 | 含 `ae32cccb`（整条回复去重）、`75aa432f`（侧边栏 Bot 分组）及其之前的全部提交 |
| `target/debug/nia-engine` | 01:37 | 含 T11 RPC 面、Bot 列表 `send_replace` 修复、agent scope（`691f5fd1`） |
| dev app 进程 | 01:43:30 起 | 日志 `/tmp/nia-dev.log` |

重编后要更新这张表，别对着旧 build 讨论。重编命令：

```bash
cd apps/zgx && . ../../scripts/shared-target.sh && nia_use_target "$PWD" \
  && cargo build --offline --release --bin nia-zgx        # 桌面端，约 2.5 分钟
cd ../.. && . scripts/shared-target.sh && nia_use_target "$PWD" \
  && cargo build --offline -p nia --bin nia-engine        # 引擎（二进制属于 nia 包）
```

## 1. 建一个 Bot（向导六步）

1. 侧边栏点 **Bot** 那一行 → 右边是 Bot 页（标题「Bot」，页签「Bot / 看板 / 收件箱」）。
2. 点 **新建 Bot** → 弹出「新建 Bot · 1/6」。
3. 逐步：
   - 1/6 **它叫什么？** 填「代码管家」→ **继续**
   - 2/6 **它是做什么的？** 填「守住 relay 的测试是绿的。在工作树里干活，绝不在 main 上。」→ **继续**
   - 3/6 **用哪个智能体？** 选 Claude Code，模型可留空 → **继续**
   - 4/6 **哪些项目？** 勾一个（项目来自账号的 Nia Space；没有项目也能建，Bot 之后再绑）→ **继续**
   - 5/6 **一次跑几张？** 填 5 → **继续**
   - 6/6 **最后看一眼** → **建这个 Bot**
4. 期望：对话框关掉，列表里多一行「代码管家」，右边有「打开 / 设置」两个按钮。
5. 不对时看：向导的每一步高度固定（`BODY_H`），点「继续」没反应多半是旧版本；引擎日志里应有 `CreateBot` 的记录。

## 2. 打开 Bot 的主会话（人格注入）

1. 点这一行的 **打开** → 会话打开。
2. 期望：会话里 agent 的第一轮回答带着人格（说得出自己是干什么的、只写工作树）。
3. 不对时看：
   - 顶部红条（panic）→ 引擎日志/app 终端里的 `duplicate virtual list child key`；
   - 引擎日志 `rpc: refused an agent's call outside its scope` → Bot 工具没放行给这个会话。

## 3. 让 Bot 开一张工单

1. 在输入框里说：「帮我开一张工单：把 relay 的单元测试跑通并修好」，回车。
2. 期望：agent 调 `ticket_create` 工具（工具调用行显示 ticket_create），工单出现在 Bot 页的 **看板**。
3. 不对时看：引擎日志有没有 `refused an agent's call outside its scope`（有＝scope 还没修好）；app 终端里 MCP 工具的报错。

## 4. 看板（工单状态）

1. Bot 页 → **看板** 页签。
2. 期望：分组是「待办 / 进行中 / 等待你 / 已完成」；新工单先在「进行中」（worker 已经在跑），worker 跑完变成「已完成」。
3. 行上的按钮：**打开**（看 worker 的会话）、**重试**、**取消**。

## 5. 收件箱

1. Bot 页 → **收件箱** 页签。
2. 期望：worker 提问（要人确认、缺信息）时这里有一行，写着「是哪个 Bot · tk-N · 标题」和它在等什么；点开跳到 worker 的会话。
3. 没有提问时是「没有人在等你」。

## 6. 重启后还在

1. 退出 app（`Cmd+Q`），再按第 0 步起一次。
2. 期望：**Bot 列表里还有「代码管家」**（这正是 `watch` 通道那个 bug 修掉前会空的地方）；人格与记忆还在。

## 引擎侧的自查（不用屏幕）

```bash
sqlite3 ~/.nia-staging/profiles/local/bots.sqlite3 \
  "select id,name,folder,harness,home_chat_id from bots; select count(*) from tickets;"
```

## 与方案的三处偏差

一期实现与 `2026-12-09-phase1-bot-core.md` / `2026-12-09-bot-capabilities.md` 有三处
有意不一致，另外两处小增补记在末尾。

### 1. 桌面端的入口：侧边栏一行，不是 Settings 里的一页

- **方案**：§6 说 Bots 是一个设置区块（`screens/settings/bots.luau`，`add(bots, "bot", "Devices")`），
  Bot 页从设置里进。
- **我们**：主要入口是**侧边栏的一行「Bot」**（`screens/shell/sidebar.luau` 的 `sidebar_pages`），
  点开在聊天区的位置显示 Bots 页（`/bots/:tab`）；设置里那一页也留着（Devices → Bots），
  它是同一个 `list.view()`，作为「设置里找得到」的兜底。
- **为什么**：Bot 的会话（主会话与 worker 会话）都要在侧边栏里跟普通会话并排出现，
  并按 Bot 分组；入口与分组放在一起，才说得清「这些会话是谁的」。设置页只覆盖在聊天
  之上、没有侧边栏，进得去出不来一个会话。
- **二期**：若飞书等渠道接进来，「Bot 设置」可能需要独立窗口（现在的 `ds.Sheet` 只够一期字段）。

### 2. memory 检索：线性扫描文件，`memory_fts` 建了没填

- **方案**：§4 说 `memory_recall` 走账本里的 `memory_index` + `memory_fts`（FTS5）检索。
- **我们**：`memory_recall` 走 `crates/bot/src/files.rs` 的 `BotFiles::recall()`——现读
  `MEMORY.md` 与 `memory/<topic>.md`，逐行做子串匹配。账本里的 `memory_index` /
  `memory_fts` 表随 DDL 建好了，但一期不写入、不查询。
- **为什么**：一期记忆的读取面就是「最近 200 行进 prompt」，行数少、扫描是微秒级；
  FTS 的代价在**维护**（每次记住/淘汰/手改文件都要重建索引，而文件才是真相，
  人在编辑器里改过之后索引就漂了）。等记忆有整批写入路径（三期的夜间整理）再让它
  成为唯一的写入口，索引才不会漂。
- **二期/三期**：夜间整理与 Undo 落地时，把写入统一收口到引擎，填 `memory_fts`
  并在 `rebuild_memory_index()` 里做全量重建；`recall` 再切过去。

### 3. folder slug：中文走拼音转写，不是 ASCII-only 归一化

- **方案**：`2026-12-09-bot-capabilities.md` §7.10 的 `botFolderName` 规则是
  NFKD → 小写 → 非字母数字转 `-` → 截 40 → 撞名加后缀。
- **我们**：`crates/bot/src/ids.rs` 的 `folder_slug()` 在这条规则上多一步——汉字先用
  仓库既有的 `pinyin`（`pinyin.plain()`）转写再落 `-`，即「代码管家」→ `dai-ma-guan-jia`；
  纯 ASCII-only 的实现会把中文名整条抹成空串。另有 Windows 保留名（con/prn/aux/nul…）
  追加 `-bot`、空结果回 `bot`、撞名加 `-2`/`-3`。
- **为什么**：目录名要人能读、要在 shell 里打得出来、要在 macOS/Linux/Windows 三处都安全；
  仓库里分支名的中文处理（`crates/engine/src/repos.rs` 的 `slug_fragment`）本来就是
  这个约定，Bot 的目录名跟着它走，用户不会有第二套心智模型。
- **二期**：拿不到 Orca 的 `bot-folder-name.js` 源码（`~/orca` 不是那个 Orca），
  若日后对齐到它的 CJK 处理，只改 `folder_slug` 一处；已有 Bot 的 folder 不改名
  （改目录要迁移，属于不可逆操作）。

### 两处小增补（不改语义）

- `GetBot` 多回一个 `soulText`：Bot 设置面板要编辑 SOUL.md，而它是文件不是账本行；
  少了它面板得为「读文件」再开一个方法。
- 向导第四步不再要求至少选一个项目：没有项目的账号也能先把 Bot 建出来，之后再绑；
  没有项目时那一页显示 `bots.wizard.step_projects_empty` 的提示。
