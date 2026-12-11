# 一期实施计划：把 Bot 组织起来，并让它把工单派到项目上

> 配套总方案：`docs/plans/2026-12-09-bot-capabilities.md`（含 Orca / router-agent 的调研与取舍）。
> 本文只讲**一期做什么、怎么落地、怎么验收**。

## 0. 一期的边界

### 0.1 一期做

1. **Bot 实体与目录**：建/改/删 Bot；`~/.nia/profiles/local/bots/<folder>/` 下的
   `SOUL.md`、`MEMORY.md`、`memory/`、`memory/history.jsonl`、`.agents/skills/workspace/SKILL.md`
   （Agent 改自己文件的规矩）、`home/`（放临时文件的地方）；账本 `bots.sqlite3`。
2. **人格注入**：`SOUL.md`（+ `MEMORY.md` 摘要）每轮进主会话的 system instructions，
   改文件下一轮即生效。
3. **项目清单**：Bot 绑定若干 Nia Space（项目），带别名、基分支、工作区模式、项目说明。
4. **主会话**：每个 Bot 一个顶层 chat，人可以直接跟它说话。
5. **开单**：跟 Bot 说话 → Bot 调 `bot_ticket_create` → 账本里出现一张工单。
6. **派工**：Bot 选项目 → 建独立 worktree → 起 worker 会话（顶层 chat）→ 发派工包；
   并发默认 5 张同时跑，超出的排队。
7. **状态推进与汇报**：worker 会话状态 → 工单状态；完成后在主会话里给一条汇总。
   工单的 `done` 由 **Bot 自己判定**（对照开单时的 `done_means`），不设人工验收。
8. **记忆工具**：`bot_memory_remember`（Bot 主动写、人也能直接改文件）。
9. **桌面端界面**：Bots 列表 / 新建向导 / 设置面板 / 工单看板 / 收件箱；侧边栏按 Bot 分组。

### 0.2 一期明确不做（推到后面）

| 不做 | 去哪 | 理由 |
| --- | --- | --- |
| 飞书 / Slack 渠道 | 二期 | 渠道只是消息入口，核心不依赖它 |
| 手机 App 上的 Bot | 多设备期 | 桌面端先跑通 |
| 记忆自动总结、夜间整理、Undo | 三期 | 一期只做工具，记忆内容由人/Bot 主动写 |
| 预算、日预算截断 | 调度期 | 一期并发闸门够用 |
| 静默巡检（10 分钟无进展） | 调度期 | 一期靠会话事件推进 |
| 主会话「换脑」 | 调度期 | 一期主会话还短 |
| PR 门禁（PR 未合不许 Done） | 二期 | 一期 `Done` 由 Bot 判定 |
| 多设备托管租约、常开托管 | 多设备期 | 一期单机 |
| 非对话事件源（GitHub/cron/webhook） | 扩展期 | — |
| Bot 之间通信（handoff/question） | 扩展期 | — |

### 0.3 一期验收（一条手工脚本）

```
1. 桌面端新建 Bot「代码管家」：人格填一句话，绑定两个项目（nia / relay），并发 5。
2. 打开它的主会话，说：「把 nia 的登录超时改成 30 秒」和「给 relay 补一条 README 段落」。
3. 看板出现两张工单：#1 Running、#2 Running（同时跑，各自独立 worktree）。
4. 看侧边栏：两个 worker 会话分别在各自项目的工作区里，git status 干净互不干扰。
5. worker 问「要不要改 iOS？」→ 收件箱出现一条 → 点「不改」→ worker 继续。
6. worker 完成后 → 主会话收到一条汇总（结论 + PR/改动摘要）→ 工单进 Done。
7. 重启 Nia → Bot 还在、记忆还在、人格还在；再问一次「这个仓库怎么验证？」，
   Bot 直接读 `MEMORY.md` 答出之前记住的 `scripts/dev.sh affected`。
```

## 1. 端到端流程

```mermaid
sequenceDiagram
  participant U as 人（桌面端）
  participant H as BotHost（引擎内）
  participant M as Bot 主会话
  participant T as TicketEngine
  participant W as Worker 会话

  U->>H: 建 Bot（向导：人格/大脑/项目/并发）
  H->>H: 写 ~/.nia/.../bots/<folder>/ + bots.sqlite3
  H->>M: 建顶层 chat（title=Bot 名）
  Note over M: 每轮注入 <bot_soul> SOUL.md + MEMORY 摘要

  U->>M: 把 nia 的登录超时改成 30 秒
  M->>T: bot_ticket_create(标题/项目/分支/验收)
  T->>T: 校验项目在白名单 + 并发闸门（默认 5）
  T->>W: 建 worktree → 建顶层 chat → 发派工包
  W-->>H: 会话事件（Working → AwaitingInput → 结束）
  H->>T: 状态迁移（todo→running→waiting→done）
  H->>M: 汇总消息（结论 / PR / 改动摘要）
```

**要点**：Bot Host 是**编排者**，不是聊天代理。人只跟主会话说话；主会话里的 agent 负责
「理解人话 → 调 `bot_ticket_create`」；派工、状态、汇报由 Bot Host 做。这样主会话可以随时
换脑（不影响在跑的工单），派工逻辑也不会散在提示词里。

## 2. 数据模型与落盘

### 2.1 线上类型（`crates/proto/src/bot.rs`）

UI 与引擎都要看这些类型，所以放 `crates/proto`（照 `entities.rs` 的做法）：

```rust
// crates/proto/src/bot.rs
pub struct Bot {
    pub id: String,                 // "bot_<ulid>"
    pub name: String,
    pub folder: String,             // 数据目录 slug
    pub harness: HarnessId,
    pub model: Option<String>,
    pub home_chat_id: String,       // 主会话
    pub policy: BotPolicy,
    pub projects: Vec<ProjectBinding>,
    pub created_at: DateTime<Utc>,
    pub updated_at: DateTime<Utc>,
}

pub struct BotPolicy {
    pub max_concurrent_tickets: u8,   // 默认 5
    pub max_open_tickets: u8,         // 默认 20
    pub access: AccessMode,           // 默认 Auto；harness 不支持时退回 Supervised
    pub sandbox: SandboxLevel,        // 默认 WorkspaceWrite
}

pub struct ProjectBinding {
    pub space_id: String,             // Nia 的 Space（项目）
    pub alias: String,                // 本地昵称
    pub base_branch: String,
    pub checkout: CheckoutMode,       // Worktree | Shared
    pub instructions: String,
    pub max_concurrent: Option<u8>,
}

pub enum TicketStatus { Todo, Running, Waiting, Done, Cancelled }

pub struct Ticket {
    pub id: String,               // "tk-12"
    pub bot_id: String,
    pub number: u32,
    pub title: String,
    pub brief: String,
    pub done_means: String,
    pub request: String,          // 发起人的原话
    pub status: TicketStatus,
    pub need: Option<Need>,       // Waiting 时必填
    pub project: ProjectBinding,  // 开单时确定的项目与基分支
    pub worker_chat_id: Option<String>,
    pub worktree: Option<WorktreeRef>,
    pub attempt: u8,
    pub created_at, updated_at, closed_at,
}
```

`Need { kind: NeedKind, note: String, question: Option<String>, options: Vec<String> }`，
`NeedKind = Input | Approval | Review | Unblock`。

**一期不改 `Chat` 结构**。Bot 与会话的关联只存两处：`bots.home_chat_id` 与
`tickets.worker_chat_id`。理由：加 `Chat.bot_id` 要动会话文档的列与迁移
（`crates/doc/src/registry.rs:1968` 一带），代价远大于收益；界面按 Bot 分组时，
从账本里查这两个 id 就够。跨设备同步那一期再评估要不要变成真字段。

### 2.2 `crates/bot` 包结构

```
crates/bot/
├── Cargo.toml
└── src/
    ├── lib.rs        # re-export
    ├── model.rs      # 内部模型（与 proto 类型互转）
    ├── ids.rs        # bot_<ulid> / tk-<n> / folder slug 规则
    ├── state.rs      # 四态状态机（纯函数：事件 → 状态）
    ├── store.rs      # SQLite（DDL + CRUD）
    ├── files.rs      # SOUL.md / MEMORY.md / memory/*.md / history.jsonl
    ├── prompt.rs     # 主会话上下文块 + 派工包
    └── project.rs    # 项目解析（别名 / 路径 / Space id / 候选）
```

`crates/bot` **不依赖引擎**，只依赖 `nia-proto` 与 `rusqlite`（引擎已经在用 rusqlite，
版本对齐即可）。所有 IO 都在 `store.rs` / `files.rs` 里，方便单测。

### 2.3 账本 schema（`bots.sqlite3`）

放在 profile store root 下（Local scope → `~/.nia/profiles/local/bots.sqlite3`，
Synced scope → 对应账号目录），跟着 scope 走，与 `project-actions.json` 同级
（`crates/engine/src/project_actions.rs:72` 就是这个套路）。

```sql
PRAGMA journal_mode=WAL;

CREATE TABLE bots (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL,
  folder TEXT NOT NULL UNIQUE,
  harness TEXT NOT NULL,
  model TEXT,
  home_chat_id TEXT,
  max_concurrent_tickets INTEGER NOT NULL DEFAULT 5,
  max_open_tickets INTEGER NOT NULL DEFAULT 20,
  access TEXT NOT NULL DEFAULT 'auto',
  sandbox TEXT NOT NULL DEFAULT 'workspace-write',
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL
);

CREATE TABLE project_bindings (
  bot_id TEXT NOT NULL,
  space_id TEXT NOT NULL,
  alias TEXT NOT NULL,
  base_branch TEXT NOT NULL DEFAULT 'main',
  checkout TEXT NOT NULL DEFAULT 'worktree',
  instructions TEXT NOT NULL DEFAULT '',
  max_concurrent INTEGER,
  PRIMARY KEY (bot_id, space_id)
);

CREATE TABLE tickets (
  id TEXT PRIMARY KEY,            -- "tk-12"
  number INTEGER NOT NULL UNIQUE,
  bot_id TEXT NOT NULL,
  title TEXT NOT NULL,
  brief TEXT NOT NULL DEFAULT '',
  done_means TEXT NOT NULL DEFAULT '',
  request TEXT NOT NULL DEFAULT '',
  status TEXT NOT NULL CHECK (status IN ('todo','running','waiting','done','cancelled')),
  need_kind TEXT,                 -- input | approval | review | unblock
  need_note TEXT,
  need_question TEXT,
  need_options TEXT,              -- JSON 数组
  space_id TEXT NOT NULL,
  alias TEXT NOT NULL,
  base_branch TEXT NOT NULL,
  worker_chat_id TEXT,
  worktree_path TEXT,
  worktree_branch TEXT,
  attempt INTEGER NOT NULL DEFAULT 0,
  created_at INTEGER NOT NULL,
  updated_at INTEGER NOT NULL,
  closed_at INTEGER
);
CREATE INDEX idx_tickets_bot ON tickets(bot_id, status, updated_at DESC);

CREATE TABLE ticket_events (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ticket_id TEXT NOT NULL,
  at INTEGER NOT NULL,
  kind TEXT NOT NULL,              -- created | status | note | dispatched | artifact
  actor TEXT NOT NULL,             -- owner | bot | worker
  data TEXT NOT NULL DEFAULT '{}'  -- JSON
);
CREATE INDEX idx_ticket_events ON ticket_events(ticket_id, id);
```

记忆不进账本：`MEMORY.md` 与 `memory/<topic>.md` 就是全部，检索靠 Bot 自己读文件，
不需要派生索引。

### 2.4 目录与文件格式

```text
~/.nia/profiles/local/bots/<folder>/
├── SOUL.md              # 人格与守则（唯一真相）
├── MEMORY.md            # 一行一条事实（索引层，最新的在最上）
├── memory/
│   ├── <topic>.md       # 细节
│   └── archive.md       # 淘汰归档（一期没做整理，永远是空的）
├── memory/history.jsonl # 每次写入一行：{at, by, op, line, topic}（一期没有调用方，永远是空的）
├── .agents/skills/workspace/SKILL.md  # Agent 改这些文件的规矩（人格块每轮指向它）
├── .agents/skills/operations/SKILL.md # Agent 跑活的流程：分诊、开单、盯 worker、收工
└── home/                # 放临时文件的地方（见 3.1）
```

主会话的 cwd 就是 Bot 目录本身：`workspace-write` 沙箱的可写根 = cwd，于是 agent 用
文件工具**可以直接改** `SOUL.md` / `MEMORY.md` / `memory/<主题>.md`——这正是「Agent 自己
维护自己的记忆与人格」的形态。规矩写在 `.agents/skills/workspace/SKILL.md`（同一份内容也放进
`.claude/skills/workspace/SKILL.md`，给认这个目录的 harness），人格块每轮指向它。
`bot_memory_remember` 保留为便捷写法（写一行 / 写主题并留指针），不是唯一入口。
`home/` 是留给临时文件的地方，agent 也可以在里面放东西。

`<folder>` 规则照 Orca 的 `botFolderName`（`shared/bots/bot-folder-name.js`）：
NFKD → 小写 → 非字母数字转 `-` → 去首尾 `-` → 截 40 字符；撞名加 `-2`、`-3`。
保留 Windows 保留名（`con`/`prn`/…）加 `-bot` 后缀（照抄 Orca，避免跨平台踩坑）。

`SOUL.md` 模板（创建时写入，人可改）：

```markdown
# <Bot 名>

你是 <Bot 名>，一个在 Nia 里干活的 Bot。

## 做什么
（默认空。人写清楚这个 Bot 负责哪类活。）

## 不做什么
- 不自己合并 PR
- 不动不在项目清单里的仓库
- 不替人批准权限请求

## 怎么汇报
（一句话说清：结论先行、带 PR 链接、说清还需要人做什么。）
```

`MEMORY.md` 行格式（照 Orca：一行一条，最新在上）：

```text
# Memory

- 2026-12-09 nia 仓库验证用 `scripts/dev.sh affected`，别跑全量 · from: tool
- 2026-12-09 张三负责后端，接口变更先问他 · from: owner
```

`bot_memory_remember` 写一行（带 `topic` 时写进 `memory/<topic>.md`，并在 `MEMORY.md`
顶部留一行指针）。Agent 也可以直接用文件工具改 `MEMORY.md` / `memory/<主题>.md` /
`SOUL.md`——规矩写在 Bot 目录里的 `.agents/skills/workspace/SKILL.md`，人格块每轮指向它。
一期不整理、不归档。

## 3. 引擎侧编排（`crates/engine/src/bot/`）

```
crates/engine/src/bot/
├── mod.rs        # BotHost：对外 façade
├── host.rs       # 建 Bot / 删 Bot / 主会话 / 人格注入源
├── dispatch.rs   # 派工流水线：解析项目 → worktree → worker 会话 → 派工包
├── scheduler.rs  # 并发闸门（默认 5）+ 队列
├── watcher.rs    # 订阅 worker 会话事件 → 推进状态
└── reporter.rs   # 汇总汇报回主会话
```

### 3.1 建一个 Bot（`host.rs`）

顺序（任一步失败就回滚已写的文件）：

1. 校验名字（≤40 字符、非空）；算 `folder`（撞名加后缀）。
2. `mkdir -p ~/.nia/.../bots/<folder>/{memory,home}`，写 `SOUL.md`（模板 + 名字）、`MEMORY.md`
   （`# Memory` 头）、`.agents/skills/workspace/SKILL.md`（改文件的手册）、
   `.agents/skills/operations/SKILL.md`（跑活的作业流程手册），两份手册都再写一份到
   `.claude/skills/` 下（同一份内容，给认这个目录的 harness）。
3. `bots.sqlite3` 插 `bots` 行（事务）。
4. 建主会话：`workspace.create_chat_hosted(chat_id, None, Some(device_id), None, config,
   Some(cwd), None, None)`。
   - `cwd` = **`~/.nia/.../bots/<folder>/`**（Bot 目录本身）。
     主会话拿 `workspace-write` 沙箱，可写根 = cwd，于是 agent 用文件工具能直接改
     `SOUL.md` / `MEMORY.md` / `memory/<主题>.md`——这正是「Agent 自己维护自己的人格与
     记忆」的形态。规矩写在 Bot 目录里的 `.agents/skills/workspace/SKILL.md`，人格块每轮指向它。
     `home/` 留给临时文件。
   - `space_id = None` + `device_id = Some(本机)`，走「无项目会话」那条路
     （`crates/engine/src/workspace_host.rs:1205` 的 `projectless` 分支）。Bot 目录既不是
     `~` 也不是 scratch 路径，所以不会被 projectless 逻辑改写成临时目录
     （`crates/proto/src/projectless.rs:47`）——**这一点要在 T6 里写断言钉住**。
   - 之后把 `chat_id` 写回 `bots.home_chat_id`，并把会话标题设成 Bot 名。
5. 主会话的第一条消息由系统发：`[Bot 已就位]` + 人格摘要（让人一眼看到它被创建了）。

### 3.2 人格注入：改 `SOUL.md` 下一轮就生效

现成的钩子：`crates/engine/src/sessions.rs:4163` 的 `nia_system_instructions()`——
引擎在每次 run 开始时盖章一段 system instructions，harness 以 `<nia_cli>…</nia_cli>`
块 prepend 到 prompt 前面（`crates/harness/src/lib.rs:1202` 的 `prepare()`）。
harness 用 **digest** 记住「这段 instructions 发过没有」：内容变了 digest 就变，
下一轮会**重新发一遍**（`instruction_digest` / `instructions_already_delivered`）。

所以一期只要：

```rust
// crates/engine/src/sessions.rs
pub(super) fn nia_system_instructions(&self, chat_id: &str, ...) -> Option<String> {
    let mut out = nia_mcp::cli_instructions(...);        // 现有内容
    if let Some(bot) = self.bots.bot_for_home_chat(chat_id) {   // 新增
        out.push_str(&bot.prompt_block());               // <bot_soul> SOUL.md + MEMORY 摘要
    }
    Some(out)
}
```

`bot.prompt_block()` 的内容：

```text
<bot_soul>
[人格]
<SOUL.md 全文>

[长期记忆 · 摘要]（MEMORY.md 前 200 行，其余直接读 memory/<主题>.md）
- 2026-12-09 nia 仓库验证用 scripts/dev.sh affected · from: tool
</bot_soul>
```

注入内容每次 run 现读文件（`SOUL.md` 改了下一轮就换），**不缓存**。

> 为什么不用「首条消息注入」：那样改 `SOUL.md` 不会立刻生效，而且每次都要把人格重复
> 一遍进 transcript。用引擎现成的 system instructions 通道，既能热更新，又不出现在
> 用户的对话里。

### 3.3 Bot 工具的可见性：只有 Bot 主会话能看到

MCP server 知道自己服务的是哪个 chat（`NIA_CHAT_ID`，`crates/mcp/src/nia.rs:143`）。
照 `McpServer::SIDE_CHATS_ONLY_ENV`（`crates/proto/src/agent.rs:863`）的套路加：

```rust
// crates/proto/src/agent.rs
/// Set when the run's chat is a Bot's home chat: the Bot tools
/// (`ticket_*`, `memory_*`) are offered only then.
pub const BOT_ID_ENV: &'static str = "NIA_BOT_ID";
```

引擎在给 Bot 主会话盖章 run 时把这个 env 塞进 MCP server 的环境；MCP server 据此
决定是否列出 Bot 工具，并在 instructions 里加一段「你可以开单、可以记东西」。
worker 会话拿不到这些工具（它没有这个 env）。

### 3.4 派工流水线（`dispatch.rs`）

```text
bot_ticket_create(bot, title, project?, branch?, brief, done_means, request)
  │
  ├─ 1. 解析项目：显式指定 → 消息里的别名 → 唯一绑定 → 候选里问 Bot → 问人
  ├─ 2. 校验：项目必须在 bots.projects 里；否则拒绝并说明
  ├─ 3. 闸门：running 数 < max_concurrent_tickets ? running : todo（排队）
  └─ 4. 派工（dispatch.rs）
       ├─ repos.create_worktree_named(space.path, base_branch,
       │      &BranchName::parse("tk-<n>-<slug>"))       // 分支 nia/tk-12-login-timeout
       │     → worktree 路径 + 分支（落在 ~/.nia/worktrees/<repo>/<name>）
       ├─ workspace.create_chat_hosted(chat_id, Some(space_id), None, None,
       │      config{ harness, model, access, sandbox }, Some(worktree_path),
       │      None, None)                       ← 顶层会话，不是子会话
       └─ 发首条消息 = 派工包（prompt.rs）
```

**分支与目录的命名**：走 Nia 现成的 `BranchName` 规则（`crates/engine/src/repos.rs:2565`
的 `parse_branch_hint`：命名空间 `nia`/`feat`/`fix`/… + kebab slug），工单的 slug 用
`tk-<n>-<标题摘要>`；worktree 用 `Repos::create_worktree_named`
（`crates/engine/src/repos.rs:1441`）而不是 RPC 的 `CreateWorktree`，因为后者会自动
生成 `nia/<随机名>`，我们要的是能看出是第几张单的目录名。

**为什么 worker 是顶层会话**：Nia 的子会话（有 `parent_chat_id`）不能再建会话
（`crates/engine/src/sessions.rs:4035` 的 `delegation()` → `Delegation::Off`），
worker 就没法自己再拆一层活。代价是拿不到「父等子、子完唤醒」，但 Bot Host 是
编排者，它自己订阅会话状态（见 3.5），不需要那套。

**为什么每单一个 worktree**：`CreateWorktree` 是现成能力
（`crates/engine/src/rpc.rs:301`），一张单一个分支一份目录，同一个 Bot 同时跑 5 张单
也不会互相踩工作区。

**派工包**（`prompt.rs`，发给 worker 的第一条消息）：

```text
[工单] tk-12 · 把登录超时改成 30 秒
[项目] nia（~/code/nia）· 基分支 main · 工作区 nia/tk-12-login-timeout
[目标] 登录会话超时应为 30 秒
[验收] scripts/dev.sh affected 通过；补一条单测
[约束] 不要动 relay/ 的代码；不要改协议版本；不要自己合并 PR
[回报] 结束时给出：结论、改了什么、验证结果、还需要人做什么
```

### 3.5 状态推进（`watcher.rs`）

Bot Host 订阅每个 worker 会话的事件流：

```rust
// crates/engine/src/sessions.rs:1503
let (replay, rx) = sessions.subscribe(&chat_id, 0)?;   // 事件流 + 历史
```

事件 → 工单状态的映射：

| 会话事件 | 工单 | 说明 |
| --- | --- | --- |
| run 开始 | `todo → running` | 派工成功 |
| `AwaitingInput` | `running → waiting`（`need.kind=input`） | 问题进收件箱 |
| 审批问题 | `running → waiting`（`need.kind=approval`） | Bot 不代签，人来批 |
| run 结束（成功） | 停在 `running`，结果投给主会话 | Bot 看过结果再表态，见下 |
| run 结束（失败 / `Errored`） | `running → todo`（`attempt+1`） | 重排；超上限转 `waiting{unblock}` |
| 人取消 | 任意 → `cancelled` | |

**谁把单标成 done**：`done` 由 **Bot 自己判定**，不设人工验收。成功结束后 watcher 只做两件事：
把结果摘要投进主会话、保持工单 `running`。Bot 在那一轮里调 `bot_ticket_update(status=done)`
（或觉得没做完就退回 `todo` 并说明缺什么）。**兜底**：主会话那一轮结束时工单仍是
`running`，watcher 按 `done` 收尾并在 `ticket_events` 里记 `actor=auto`——这样 Bot 就算
那一轮只说了句「收到」，工单也不会永远挂着。

收件箱 = 所有 `status=waiting` 的工单，按 `need.kind` 分组。

### 3.6 并发闸门（`scheduler.rs`）

- `max_concurrent_tickets` 默认 **5**，可配（每个 Bot 一份）。
- 计数口径：`status='running'` 的工单数。
- 满员时新工单停在 `todo`（**不建会话、不起进程**）；有工单结束时，从 `todo` 里按
  FIFO 取一张派工。
- 一期不做预算、不做优先级；`todo` 的顺序就是创建顺序。

### 3.7 汇报（`reporter.rs`）

- worker 结束 → 更新工单 → **在主会话发一条**消息：
  `[工单 #12 完成] 把登录超时改成 30 秒 · 改了 2 个文件 · PR: … · 验收标准：affected 通过`。
- 一期不做「进展汇报」（进度合并、90s 节奏那套留调度期）。
- 主会话收到的是**普通消息**，不是唤醒——Bot Host 直接调 `send_message` 到主会话。

## 4. MCP 工具（只有 Bot 主会话有）

| 工具 | 入参 | 出参 | 说明 |
| --- | --- | --- | --- |
| `bot_ticket_create` | title, brief, done_means, project?, branch?, request | ticket id | 开单（`project` 传别名或 Space id） |
| `bot_ticket_update` | ticket_id, status?, note?, artifact? | — | 改状态 / 补信息 / 附产物（`status` 受状态机约束） |
| `bot_ticket_list` | status?, bot_id? | 摘要列表 | 查询 |
| `bot_ticket_get` | ticket_id | 详情 | 查询 |
| `bot_project_list` | — | 候选项目 + 别名 + 说明 | 让 Bot 知道能派到哪 |
| `bot_memory_remember` | text, topic? | — | 写一行进 `MEMORY.md`（或 `memory/<topic>.md`） |

**约束**：这些工具只能把状态改到状态机允许的目标；**`done` 由 Bot 自己判定**——
worker 跑完、Bot 评估结果符合 `done_means` 就直接 `done`，不设人工验收环节。
「PR 还开着就当没做完」这类外部校验一期**不做**（二期加）；Bot 不能改自己的
`access` / `sandbox`。人想复核的时候仍然可以看账本里的 `ticket_events`（谁在什么时候
把单推到了什么状态），审计链是完整的。

`need.kind = review` 保留，但降级为**可选**：Bot 觉得「这版方案想让人看一眼」时才用，
不是每张单的必经步骤。

## 5. RPC 面

新增方法（`crates/rpc/src/lib.rs` 的 `methods` 常量 + `crates/engine/src/rpc.rs` 的
分发）：

| 方法 | 用途 |
| --- | --- |
| `ListBots` | Bot 列表（摘要：名字、人格首句、项目数、在跑数） |
| `GetBot` | 单个 Bot 详情 |
| `UpsertBot` | 建 / 改 Bot（含项目清单） |
| `DeleteBot` | 删 Bot（连目录；主会话归档不删） |
| `WatchBots` | Bot 变化流（full-snapshot + 增量，照 `WatchChats` 的形状） |
| `ListTickets` / `GetTicket` / `WatchTickets` | 工单账本 |
| `CancelTicket` / `RetryTicket` / `CloseTicket` | 人工操作 |
| `ListBotInbox` | 需要人处理的事项 |

**能力标志**：在 `crates/proto/src/workspace.rs` 的 `capabilities` 里加
`BOT_V1 = "bot-v1"`；旧设备看到它就当 Bot 不存在（不渲染入口、不尝试同步）。
渠道将来单独一个 `BOT_CHANNEL_V1`。

**同步**：一期 Bot 账本**不跨设备同步**（与「记忆只在本机」一致）。若将来要同步，
走 `crates/sync` 的行级 LWW，`bots` 表小、`tickets` 表中等。

## 6. 桌面端界面（Luau，改 UI 不用编 Rust）

> 视觉稿：`docs/plans/2026-12-09-phase1-bot-ui.html`（新增向导与设置面板的完整 mock）。

### 6.1 入口与信息架构

两个地方看得到 Bot，指向同一份数据：

| 入口 | 干什么 | 落点 |
| --- | --- | --- |
| 侧边栏 **Bots** 区块 | 干活：点名字进它的主会话，展开是它开出去的 worker 会话 | `shell/sidebar.luau` |
| **设置 → Bots** | 管人：建、改、看状态 | `screens/settings/bots.luau`，注册进 `screens/settings/init.luau` 的 `add(bots, "bot", "Devices")` |
| 看板 / 收件箱 | 一张屏看所有单 | `screens/bots/board.luau`、`inbox.luau`，走 `name = "bots"` 路由 |

设置页按现有惯例：模块 `{ID, TITLE, view}` + `add(m, icon, group)`，并在
`screens/settings/init.luau` 的搜索索引里补 `search.index(...)`。图标用现成的 `"bot"`。

### 6.2 新建 Bot：六步向导（全屏模态）

不用 `ds.dialog`：第 4 步的项目列表 + 行内选项塞不进小对话框（也踩过「对话框内容
必须包一层 `column`」的坑）。做成 `screens/bots/wizard.luau`，左步骤右内容，
前面几步只改内存，最后一步一次性提交 `CreateBot`。

| 步 | 问什么 | 控件 | 校验 |
| --- | --- | --- | --- |
| 1 名字与图标 | 叫什么、一句话用途 | `ds/field` ×2、图标选择 | 名字非空；目录名自动派生并显示（`~/.nia/profiles/local/bots/<folder>/`） |
| 2 人格 | 它是谁、做什么/不做什么/怎么汇报 | `ds/markdown_edit`（源码/预览双态）+ 三个模板（空白 / 谨慎实现者 / 发布守门人） | 非空；模板只是预填，不锁定 |
| 3 大脑 | 用哪个 agent | `ds/provider_card` + `ds/model_picker` | 只列本机**已登录**账号；没有就显示「去登录」而不是空白 |
| 4 绑定项目 | 能碰哪些仓库 | `ds/list_row` + `ds/checkbox`，每行 `⋯` 展开别名 / 基分支 / 工作区模式 / 项目说明 / 并发 / 开单前是否确认 | **至少绑一个**，否则不让过 |
| 5 权限与并发 | 能跑多快、能跑多远 | `ds/segmented`（权限档 自动/每次问我；沙箱 只读/工作区可写/完全访问）、数字框（并发，默认 5；未完成单上限，默认 20） | 并发 ≥1 且 ≤8；每日预算这一期只留占位 |
| 6 完成 | 建主会话 | 展示三处落盘结果 + 「开始对话」 | 提交失败要停在 5 并把错误说清，别丢掉填的东西 |

提交是一次**事务**：写目录与三个文件 → 写账本（`bots` / `project_bindings`）→ 建主会话
（`cwd` = Bot 目录）→ 回填 `home_chat_id`。任一步失败就把已写的文件清掉，向导停在原地。

### 6.3 Bot 设置面板（单页分区）

左列是 Bot 列表 + 状态摘要（在跑 / 待办 / 记忆条数 / 项目数），右列分区：

| 分区 | 内容 | 保存 |
| --- | --- | --- |
| 人格 | `ds/markdown_edit` 读写 `SOUL.md`，⌘S / 保存按钮；另有「在编辑器里打开」给文件路径 | 显式保存；未保存时页顶有提示条 |
| 大脑 | harness + model，点「更换」走第 3 步同样的选择器 | 即时（下一张单生效） |
| 项目 | 清单行：别名、`repo · base_branch`、工作区模式；「编辑」展开同一组字段，「移除」要确认 | 即时 |
| 策略 | 并发、未完成单上限、权限档、沙箱 | 即时 |
| 记忆 | `MEMORY.md` 条数、搜索、导出、清空（清空要二次确认） | 即时 |
| 渠道（二期） | 灰掉的「还没做」 | — |
| 危险操作 | 删除 Bot | 见下 |

**删除的确认文案**必须说清三件事：删 `bots/<folder>/` 整个目录（人格与记忆一起没）、
删账本里的 Bot 行、**主会话与它开出去的会话只归档不删**（会话记录仍在历史里）。

顶栏放「暂停接单」：`Bot.paused = true` 后不再认领 `todo`，在跑的 worker 不受影响。
这一期不做「复制 Bot」，但字段设计上别挡住它（目录与账本是分开的，复制只是再写一份）。

### 6.4 保存与生效

| 改什么 | 什么时候生效 | 怎么保证 |
| --- | --- | --- |
| 人格 `SOUL.md` | **下一轮** | 每轮 run 现读文件；内容摘要变了就重新下发（见 §3.2） |
| 记忆 `MEMORY.md` | 下一轮 | 同上 |
| 项目清单 / 并发 / 权限档 | 立刻 | 下一张单按新配置跑 |
| 换大脑 | 下一张单 | 已在跑的 worker 不换 |

设置页的字段走「改完即存」（`UpsertBot`），右上角闪一下「已保存」；人格编辑器是显式
保存，避免打字打到一半的半句话被注入系统提示。

### 6.5 落点

| 页面 | 文件 | 要点 |
| --- | --- | --- |
| Bots 列表 | `apps/zgx/ui/screens/bots/list.luau` | 每行：图标、名字、人格首句、在跑数、待办数；新建 / 暂停 / 删除 |
| 新建向导 | `apps/zgx/ui/screens/bots/wizard.luau` | 六步，见 §6.2 |
| 人格编辑器 | `apps/zgx/ui/screens/bots/soul_editor.luau` | `ds/markdown_edit` + `ds/markdown` 预览 |
| 项目选择 / 编辑 | `apps/zgx/ui/screens/bots/projects_pick.luau` | 对话框内容包一层 `column` |
| Bot 设置 | `apps/zgx/ui/screens/settings/bots.luau` | 分区见 §6.3；`add(bots, "bot", "Devices")` |
| 工单看板 | `apps/zgx/ui/screens/bots/board.luau` | 四列 `todo/running/waiting/done`；`waiting` 按 `need.kind` 分小标 |
| 收件箱 | `apps/zgx/ui/screens/bots/inbox.luau` | 跨 Bot 合并，按 Bot 分组 |
| 数据订阅 | `apps/zgx/ui/account/bots.luau` | 照 `account/sessions.luau` 的 `sessions.now:get()` 形状，订阅 `WatchBots` / `WatchTickets` |
| 路由 | `apps/zgx/ui/screens/shell/route.luau` + `shell/fit.luau` | 新增 `name = "bots"` 路由 |
| 侧边栏 | `apps/zgx/ui/screens/shell/sidebar.luau` | Bot 分组：主会话 + 它的 worker 会话（缩进），折叠状态存本地 |

路由要点：`shell/init.luau:170` 那类「哪些 name 走哪个 screen」的分支要加 `bots`；
`fit.luau:143` 的 `id` 计算也要加。

### 6.6 边界与坑

- `ds.Dialog` 里塞表单必须包一层 `column`，否则控件不排布。
- 一行别塞多个 `ds/select`（会变成一列下拉，很吵）；档位用分段，可选值多才用下拉。
- 向导第 4 步的行内选项要留在对话框层里，别挂到主页面（会脱离 z 序）。
- 空状态：没有 Bot 时给一张卡 + 一个「新建 Bot」，不要空白列表。
- harness 未登录、引擎未起，都沿用现有 callout 的说法，不显示空白。
- Luau 界面测试的 fixture 开头 `require("@app/test_english")`，Rust 侧用 `common::english()`。

## 7. 任务分解（按 PR 切）

> 每个 PR 都要带：状态机单测 + 一条集成用例（假 harness）+ 涉及 UI 时的截图。
> 内循环用 `scripts/dev.sh affected` / `scripts/dev.sh test nia-bot`。

| # | 任务 | 改动 | 依赖 | 验收 |
| --- | --- | --- | --- | --- |
| T1 | `crates/bot` 骨架与状态机 | `model.rs` `ids.rs` `state.rs` | — | 状态机全覆盖单测；folder slug 规则照抄 Orca 的边界用例 |
| T2 | 文件层 | `files.rs` | T1 | 写/读 `SOUL.md` `MEMORY.md` `memory/*.md`；原子写（临时文件 + rename）。`history.jsonl` 只有形状与单测，没有调用方（见「遗留：四个没人用的记忆文件设施」） |
| T3 | 账本 | `store.rs` | T1 | SQLite DDL + CRUD 单测（临时库） |
| T4 | 线上类型 | `crates/proto/src/bot.rs` | T1 | proto 导出；`nia_proto::bot::*` 可用 |
| T5 | 引擎接线 | `crates/engine/src/lib.rs`、`bot/mod.rs` | T3 T4 | 引擎启动时打开 `bots.sqlite3`（Local/Synced scope 各一份） |
| T6 | 建/删 Bot + 主会话 | `bot/host.rs` | T5 | 建 Bot：目录 + 账本 + 主会话 + 首条消息；删 Bot：目录删除 + 账本行删 + 会话归档 |
| T7 | 人格注入 | `sessions.rs`（`nia_system_instructions`）、`bot/prompt.rs` | T5 T6 | 改 `SOUL.md` 后下一轮生效（harness 重新盖章） |
| T8 | Bot 工具 | `crates/mcp/src/tools.rs`、`jsonrpc.rs`、`crates/proto/src/agent.rs`（`BOT_ID_ENV`） | T4 T5 | 只有 Bot 主会话的 run 能看到 `ticket_*` / `memory_*`；worker 会话看不到 |
| T9 | 派工与并发 | `bot/dispatch.rs` `bot/scheduler.rs` | T6 T7 | 一张单 → worktree + 顶层 worker 会话 + 派工包；并发闸门默认 5 |
| T10 | 状态推进与汇报 | `bot/watcher.rs` `bot/reporter.rs` | T9 | worker 提问 → `waiting`；完成 → `done` + 主会话汇总 |
| T11 | RPC 面 | `crates/rpc/src/lib.rs` `crates/engine/src/rpc.rs` | T5 T6 T9 | 上面列的方法全部可用；`BOT_V1` 能力标志 |
| T12 | 桌面端 | `apps/zgx/ui/screens/bots/*`、`screens/settings/bots.luau`、`account/bots.luau`、路由、侧边栏 | T11 | 0.3 的手工脚本从头到尾跑通；向导与设置面板按 §6 与 `2026-12-09-phase1-bot-ui.html` 实现 |

建议顺序：T1 → T2 → T3 → T4 → T5 → T6 → T11（部分：Bot CRUD）→ T7 → T8 →
T9 → T10 → T12。T12 可以在 T9 之前先出「只读看板」的壳。

## 8. 测试计划

| 层次 | 内容 | 放哪 |
| --- | --- | --- |
| 单元 | 状态机（每个合法/非法迁移）、folder slug、`bot_memory_remember` 行格式与去重、项目解析优先级 | `crates/bot/src/*` 的 `#[cfg(test)]` |
| 集成 | 建 Bot → 主会话存在且标题正确 → `SOUL.md` 内容进下一次 run 的 instructions → 建工单 → 派工出 worktree 与 worker 会话 → worker 结束 → 工单 `done` + 主会话有汇总 | `crates/engine/tests/bot_*.rs` |
| MCP | 工具的 JSON schema、非 Bot 会话不可见、`bot_ticket_update` 非法迁移被拒 | `crates/mcp/src/*_tests.rs` |
| Luau | 向导与看板的 fixture（放 `apps/zgx/ui/*_fixture.luau`，开头 `require("@app/test_english")` 固定英文 locale） | `apps/zgx/ui/` + `zgx test ui` |
| 手工 | 0.3 的脚本 | 发布前 |

## 9. 风险与未决

| 风险 | 影响 | 缓解 |
| --- | --- | --- |
| 主会话能改自己的人格与记忆文件 | 可能被改坏 | `cwd` 指向 Bot 目录，agent 用文件工具能直接写 `SOUL.md` / `MEMORY.md`。规矩写在 `.agents/skills/workspace/SKILL.md` 且人格块每轮指向它；`MEMORY.md` 坏行跳过、`remember()` 只插一行不重写整份（手写内容不丢） |
| 沙箱的可写根比 cwd 宽 | 能写到 Bot 目录之外 | T6 实测：会话里写 `../` 失败。成立就是完整防线；不成立就退回「提示词约束 + 记忆格式容错」 |
| Bot 自己判定 `done`，判断偏乐观 | 看板上出现「说做完了其实没做完」 | 账本 `ticket_events` 保留每次迁移的 actor 与时间；`done_means` 在开单时写死验收口径；二期加「PR 未合并不算完成」这类外部校验 |
| worktree 分支名冲突 | 派工失败 | 分支名带工单号 `nia/tk-<n>-<slug>`；`create_worktree_named` 自己会编号（`-2`、`-3`），冲突不是问题 |
| worker 用了不支持 `Auto` 的 harness | 权限降级 | 引擎按 `list_harnesses` 的能力降级到 `Supervised`，并在工单上记录实际档位 |
| 状态机事件与真实会话状态不同步 | 工单卡在 `running` | 一期不做巡检；二期加「10 分钟无事件 → `waiting{unblock}`」 |
| 并发 5 张单把机器打满 | 卡 | 一期并发数可配（默认 5）；二期加预算与巡检 |

**已定（2026-12-09）**：

1. **主会话的 cwd = `bots/<folder>/`**（Bot 目录本身）。不放 `home/` 子目录，是因为
   Agent 要能直接改自己的 `SOUL.md` / `MEMORY.md` / `memory/`（规矩见
   `.agents/skills/workspace/SKILL.md`）；不放 `~`，是因为主会话要读得到自己的人格与记忆，
   也不能让「看下 README」落到家目录去。
2. **`done` 由 Bot 自己判定**，不设人工验收。复核靠账本事件与开单时写死的 `done_means`；
   `need.kind = review` 降级为可选（Bot 主动请人看时才用）。

## 10. 参考

- 总方案：`docs/plans/2026-12-09-bot-capabilities.md`（7.10 组织 Bot、7.11 派发到项目、
  7.12 与 Orca 的对应）。
- 可视化：`docs/plans/2026-12-09-bot-architecture.html`（架构）、
  `docs/plans/2026-12-09-phase1-plan.html`（一期总览）、
  `docs/plans/2026-12-09-phase1-bot-ui.html`（新增向导与设置面板 mock）。
- 关键代码点：`crates/engine/src/sessions.rs:4163`（system instructions）、
  `crates/engine/src/sessions.rs:1503`（会话事件订阅）、
  `crates/engine/src/workspace_host.rs:1171`（建会话）、
  `crates/engine/src/repos.rs:1429`（`create_worktree_named`）、`crates/proto/src/agent.rs:863`
  （`SIDE_CHATS_ONLY_ENV` 的做法）。
