# Bot 状态快照（state.json / state.md）方案

调研单：NIA-88。本文只定方案，不改实现；实施另开单。

用户原话："先开一个工单调研出一个方案吧，事件驱动肯定是要的（我记得我让你做了啊，比如监听 PR、监听工单状态变化、监听用户主动输入 等等），我觉得是事件和轮询都必须要，而且不要出现事件和 state.md 冲突的情况"。

所以方案要同时满足三件事：**复用已有的事件监听**、**事件驱动 + 轮询保底并存**、**两者写进同一份状态，永远不互相打架**。状态文件只是给 Bot 主会话、心跳、后台任务和排障用的**观测面**：可读、不可写、不可用于授权或改状态。

---

## 1. 现状盘点：已经有的监听器与事件源

先说结论：**事件源基本齐了，缺的不是监听，而是一个统一的落点和一份单一写入者。** 现在每个监听器各自把结果写进 `BotStore`（账本）或 worker 会话，主会话和心跳在每轮开始时各自重新查库、各自拼一份 `bot_board`，两边口径还不一样（`frontdesk::board` 和 `heartbeat::compose_prompt` 各写了一套）。

| 事件源 | 现有位置 | 触发方式 | 可直接用的字段 | 复用方式（进快照） |
| --- | --- | --- | --- | --- |
| 工单创建/状态/备注/派发/结果 | `crates/engine/src/bot/binder.rs`（唯一写路径，写后 `deps.bot.notify()`）；`TicketEvent`（`crates/proto/src/bot.rs:1229`，`id` 自增、`at`、`kind`、`actor`、`data`） | 同步事件 | 工单全字段 + `TicketView`（need / worker / result / PR / control_stage / review_pending） | 在 `binder::sync` 之后向 StateWriter 发 `Fact(TicketUpdated)`，带 `TicketEvent.id` 与 `at` |
| 人操作（owner 改状态、批/拒、回复） | `crates/engine/src/bot/service.rs`（`actor` 为 owner，带 `user_text`）；写 `TicketEvent` | 事件 | 动作类型、工单 id、用户原话、时间 | 同一条 `TicketEvent` 管道；`actor == owner` 的再写入「最近用户操作」 |
| 用户主动输入（本机主会话） | `crates/engine/src/bot/frontdesk.rs::prepare_turn`、`message_origin`（`bot-notice-` / `bot-heartbeat-` / `bot-feishu-` 前缀区分来源）；native 前台 `NativeTurnInput{authorized,user_text,...}`（`native.rs`） | 每轮进入时同步触发 | 本轮用户原话、是否授权、来源（本机/渠道） | 仅记录「用户最近一次对 Bot 说的话（截断）」到 `recentUserActions`；**本轮原话仍由现有 wire 投递，不靠快照** |
| 渠道用户输入（飞书） | `crates/engine/src/bot/intake.rs`、`channel.rs`、`feishu_webhook.rs`、`outbox.rs` | webhook / lark-cli 推送 | 发送人、可信头部、原文 | 同「用户主动输入」；入站即 `Fact(UserInput)` |
| PR / 交付真实状态 | `crates/engine/src/change_requests.rs::watch_for_branch`、`subscribe_delivery_hints`；`crates/engine/src/bot/verified.rs`（15s 轮询、`read_bound_delivery`、`follow_up::decide`）；`reconcile.rs::apply_delivery_event`（`claim_delivery_event` 幂等认领） | 事件：交付事件 `DeliveryEvent{event_id, kind, ...}`（`pr_created/pr_merged/pr_closed/conflict/review_*/ci_*`）；保底：15s 轮询 | PR 链接、state（open/merged/closed）、CI、评审、冲突、verified 结论 | 事件走 `apply_delivery_event` 之后发 `Fact(Delivery)`；轮询结果由 `state.rs` 的 30s resync 和 verified watcher 共同刷新 |
| 正在运行的子 agent / worker 会话 | `crates/engine/src/bot/watcher.rs`（订阅 `AgentEvent` broadcast，收集 `Evidence`，更新 `WorkerSnapshot`、lease 心跳、`INTERRUPT_GRACE`） | 事件：会话事件流（`JournaledEvent.seq` 单调）；保底：租约心跳 | worker 状态、`current_step`、`last_activity_at`、`waiting`、`result`、`changed_files`、最近一段话 | watcher 每收到一段文本/步骤变化发 `Fact(WorkerProgress)`（只带增量摘要，节流） |
| 后台任务（子 agent 任务） | `crates/engine/src/bot/tasks.rs`：`start_task`、`spawn_watcher`（`JournaledEvent` + `TICKER` 10s） | 事件 + 10s ticker | `BotTask{id,title,status,chat_id,result,error,...}`、最近输出 | watcher 的 `all_text` 末尾若干行 + 状态变化发 `Fact(TaskProgress)`；`store` 行由 resync 兜底 |
| 心跳 | `crates/engine/src/bot/heartbeat.rs`（`maybe_run` 由 supervisor 30s tick 调；`fingerprint` 去重；`submit` 落账） | 定时 + 结果事件 | 上次心跳摘要、建议列表、时间、是否 silent | 心跳提交后发 `Fact(Heartbeat)`，作为快照的「最近巡检」段，同时可给读方定位建议 |
| 状态变更通知流 | `crates/engine/src/bot/mod.rs` 的 `BotHost`：`watch_bots/watch_tickets/watch_tasks/watch_inbox` + `notify()` | watch 通道 | 变更信号（不带差异） | 直接订阅：`tickets`/`tasks` 的 watch 作为 writer 的"有变化，安排 resync"的唤醒信号 |
| 工单/后台任务/记忆的存储真源 | `BotStore`（`bots.sqlite3`）、会话 journal | 查询 | 全量 | resync 的唯一真源：任何事件丢失最终都由它纠正 |

已经可复用的好机制，本方案直接沿用而不另造：

- **幂等键**：`DeliveryEvent.event_id`（稳定哈希）+ `claim_delivery_event`；`TicketEvent.id`；`JournaledEvent.seq` 已是每会话单调序号。
- **原子写**：`crates/bot/src/files.rs` 的 `BotFiles` 对 SOUL/MEMORY/HEARTBEAT 都是「写临时文件再 rename」；`state.*` 放进同一个目录、用同一套写法。
- **单一写路径**：`binder.rs` 是工单投影的唯一写者；本方案的单一写者原则是同一思路延伸。
- **提示词注入防护**：现有 `escape_data` / `escape_prompt_data` 与 `<bot_board trust="data-only">`；状态块沿用 `<bot_state trust="data-only">`。

---

## 2. 快照的落点、结构与长度上限

### 2.1 文件位置

每个 Bot 一个目录 `bots/<folder>/`（`BotFiles::root()`），快照放在同目录下：

- `state.json` —— 机器读（主会话、心跳、后台任务、调试命令）。**唯一权威副本**。
- `state.md` —— 人读 / 模型读的渲染版，**由 `state.json` 同一份内存模型派生**，不单独维护，每次随 `state.json` 一起整体重写。不读入、不回流。

两个文件都是**派生物**：删掉即重建（下一次 resync）。接受外部手改也不被采纳。不进 registry、不上同步（和 SOUL.md 一样是本地文件）。

### 2.2 顶层结构（`schemaVersion: 1`）

```json
{
  "schemaVersion": 1,
  "botId": "…",
  "seq": 142,
  "generatedAt": "2026-12-30T08:12:31Z",
  "lastEventAt": "2026-12-30T08:12:29Z",
  "lastResyncAt": "2026-12-30T08:12:00Z",
  "writeError": null,
  "sections": {
    "tickets":     { "updatedAt": "…", "seq": 140, "source": "event", "freshForMs": 45000 },
    "background":  { "updatedAt": "…", "seq": 141, "source": "poll",  "freshForMs": 45000 },
    "userActions": { "updatedAt": "…", "seq": 142, "source": "event", "freshForMs": 0 },
    "heartbeat":   { "updatedAt": "…", "seq": 0,   "source": "poll",  "freshForMs": 86400000 }
  },
  "tickets": [ … ],
  "backgroundTasks": [ … ],
  "recentUserActions": [ … ],
  "lastHeartbeat": { … },
  "truncated": { "tickets": 3, "backgroundTasks": 0, "userActions": 0 }
}
```

`ageMs` 不落盘，读取时由 `now - generatedAt` 计算（落盘的 `ageMs` 一时新鲜、放一天再看是错的）。`stale` 也不落盘：读方自己按 `now - section.updatedAt > freshForMs` 判定，或在输出的提示块里标注。判定规则见 §5。

### 2.3 字段清单与上限

所有字符串进快照前：折叠换行/空白、`escape_data` 同类清洗、按**字符数**（非字节，避免切坏中文）截断并加 `…`。上限是硬上限，超出的字段一律截断并在同条目 `truncated: true`；条目数超出则省略并在顶层 `truncated` 记省略数量。

**`tickets[]`（进行中/待处理的工单，最多 20 条，按「需要关注」排序：等待人 > 阻塞/失败 > 运行中 > 排队）**

| 字段 | 来源 | 上限 |
| --- | --- | --- |
| `id` | `Ticket.id` | 原样（短 id） |
| `title` | `Ticket.title` | 80 字符 |
| `status` / `controlStage` | `TicketStatus` / `ControlStage` 枚举字符串 | 枚举 |
| `project` | `Ticket.alias` | 32 字符 |
| `attempt` | `Ticket.attempt` | 整数 |
| `need` | `TicketView.need`：`kind`、`source`、`note` | `note` ≤ 120 字符 |
| `reviewPending` | `TicketView.review_pending` | bool |
| `worker` | `WorkerSnapshot`：`chatId`、`status`、`lastActivityAt`、`currentStep`（≤ 80）、`waiting`（≤ 80）、`lastMessage`（≤ 300 字符 / 最多 3 段，取最近一段话） | 见括号 |
| `result.summary` | `TicketResult.summary` | 200 字符 |
| `result.pullRequest` | `TicketResult.pull_request`（链接） | 200 字符 |
| `pr` | verified/delivery 的真实状态：`state`（open/merged/closed）、`mergeable`、`ci`（passing/failing/pending）、`review`（approved/changes_requested/pending）、`verifiedAt`、`conflict` | 枚举 + 时间 |
| `updatedAt` | store 行 `updated_at` | 时间 |
| `updatedSource` | `event` / `poll` | 枚举 |

**`backgroundTasks[]`（正在运行/最近完成的后台任务，最多 10 条）**

| 字段 | 上限 |
| --- | --- |
| `id`、`title`（80）、`status`（枚举）、`project`（32）、`startedAt`、`lastActivityAt` | 同左 |
| `tail`：最近一段输出（`all_text` 末尾） | 300 字符 / 最多 3 段 |
| `recentLog`：最近日志行（最新在后） | 最多 5 行，每行 160 字符，共 ≤ 800 字符 |
| `result` / `error` 摘要 | 200 字符 |

**`recentUserActions[]`（最近用户操作，最多 5 条，最新在前，30 天内）**

| 来源 | 字段 | 上限 |
| --- | --- | --- |
| owner 的 `TicketEvent`（状态变更、审批、回复）/ 主会话或渠道入站消息 | `at`、`source`（local/feishu/owner-ticket）、`kind`、`ticketId`（可空）、`text`（用户原话摘要） | `text` ≤ 120 字符 |

**`lastHeartbeat`（最近一次心跳，1 条）**：`at`、`trigger`（auto/manual）、`silent`、`summary`（500 字符）、`suggestions`（最多 3 条，每条 `title` 80 / `reason` 120）。

**总大小硬上限**：`state.json` ≤ 32 KiB，`state.md` ≤ 6 KiB。超出时依次裁：先裁 `backgroundTasks` 的 `recentLog`、再裁 `tickets` 低优先级条目（并记 `truncated`）、最后裁 `tail`。渲染 `state.md` 时给总额加一条「其余请用 `bot_ticket_list` / `bot_task_list` 查看」。

**不含授权字段**：`state.json` 里没有任何「已授权」「可执行」标志。是否允许派单/取消/审批仍只看本轮消息的 `MessageOrigin::User` / `NativeTurnInput.authorized`（现有机制）。即使有人篡改 `state.json` 也改不了任何状态。

---

## 3. 单一写入者与数据流

新增模块（建议）`crates/engine/src/bot/state.rs`，由 supervisor 在启动时对每个 Bot 创建**一个** `StateWriter`（唯一持有写权限的句柄）。事件源和轮询不写文件，只向它送**观察（Observation）**：

```
 事件源（binder/reconcile/watcher/tasks/heartbeat/intake …）
        │  observe(Fact{section, key, observedAt, eventId, payload})
        ▼
 ┌──────────────────────────────┐
 │ StateWriter 任务（每 Bot 一个）│ ←──── 30s resync（supervisor 已有 tick 调用）
 │  · 内存 StateModel           │ ←──── 启动时全量 resync
 │  · 串行 apply（§4 规则）      │
 │  · 节流落盘（≤5 次/秒，关键事件立即）│
 │  · 内容 hash 不变则跳过写盘   │
 └──────────────┬───────────────┘
                │ temp 文件 + rename（原子）
                ▼
      bots/<folder>/state.json + state.md
                │ 只读
                ▼
  主会话 tail / 心跳 compose_prompt / 后台任务 task_packet / 排障
```

要点：

1. **只有一个写者**。`StateWriter` 独占「写 `state.json.tmp` → rename」这一步，其他任何模块（包括心跳、主会话、UI）都没有写接口。与 `binder.rs` 是工单唯一写路径同一个原则。
2. **串行 apply**：writer 是一个 tokio 任务，所有观察走有界 `mpsc`（如 256 条）串行处理；队列满时丢弃内容、置 `dirty` 标志（合并成一次 resync），不会阻塞事件源。
3. **写入是「改内存模型 → 整体重写」**，不是各事件各自拼半份文件。事件的新旧判定只发生在内存里的 apply 中；文件永远是某一次 apply 后的完整一致视图，同一 `generatedAt` 下各 section 互相一致。
4. **节流**：普通事件 apply 后 200ms 合并写一次（活跃期最多 ~5 次/秒）；工单状态变化、PR 状态变化、用户输入、心跳提交立即 flush。轮询 resync 若内容 hash 未变，**不写盘**（空载写次数 ≈ 0，只更新内存判断；`generatedAt` 不刷新——读方按 section 的 `updatedAt` 判鲜度，而不是文件 mtime）。
5. **启动/重启**：先尝试读旧 `state.json`（只为了接续 `seq` 与判断旧数据年龄），随后立刻做一次全量 resync；resync 完成前旧文件对读方显示为 stale。`seq` 从旧文件 `seq + 1` 续，保证读方观察到的 seq 单调。

事件源接入方式（尽量复用现有调用点，各加一行 `state.observe(...)`）：

- `binder::sync` / `set_ticket_status` 等写路径之后 → `Fact(Ticket)`，带本次 `TicketEvent.id` 与 `at`。
- `reconcile::apply_delivery_event` 认领成功后 → `Fact(Delivery)`（PR 状态）；`verified::watch` 拿到 `read_bound_delivery` 新结果时同样发 `Fact(Delivery)`。
- `watcher.rs` 处理 `AgentEvent` 后（按节流）→ `Fact(WorkerProgress)`。
- `tasks.rs::spawn_watcher` 收到文本/状态变化 → `Fact(TaskProgress)`；`start_task` 创建时 → `Fact(TaskCreated)`。
- `frontdesk::prepare_turn` / `native.rs` 识别出本轮用户消息后 → `Fact(UserInput)`（只记摘要，不改本轮 wire）。
- `heartbeat::submit` 落账后 → `Fact(Heartbeat)`。
- `service.rs` 的 owner 操作 → 随 `TicketEvent` 一起进 `Fact(OwnerAction)`。

---

## 4. 事件驱动与轮询保底的分工

| 职责 | 事件驱动 | 轮询保底 |
| --- | --- | --- |
| 工单状态/need/result | `binder` 写后即发（毫秒级） | supervisor 30s resync 全量对齐 store |
| PR 真实状态 | `DeliveryEvent` 推送 / `subscribe_delivery_hints` 唤醒 | `verified::watch` 15s 轮询；30s resync |
| worker 最近一段话/步骤 | `AgentEvent` 流（即时） | lease 心跳 + 30s resync（从 `WorkerSnapshot`） |
| 后台任务进度/结果 | `JournaledEvent` + `spawn_watcher` | `TICKER` 10s + 30s resync |
| 用户输入/操作 | 入站/操作即发 | 30s resync 从 `TicketEvent(actor=owner)` 补齐 |
| 心跳结果 | `submit` 即发 | 30s resync |
| 漏事件、进程重启、外部系统变化 | — | 启动全量 resync + 30s resync 以 store 为准纠正 |

**分工原则**：事件驱动负责「快」（在既有事件发生的那条路径上顺手通知，不新增轮询、不新增对外请求）；轮询负责「对」（只从本地 store/已有 watcher 结果重建，不新增对外拉取；每 30s 一次，与 supervisor 现有 tick 同一拍）。**任何一条快照事实都必须能从 store 由轮询重建出来**——这是防止冲突的根本，快照不是独立的第二账本。事件丢了，最多 30s 后被轮询纠正；轮询跑得比事件快时（先看到新值、旧事件后到），由 §5 的时间规则保证旧事件不会把新值盖回去。

---

## 5. 冲突防呆：事件与状态永远不打架

用户明确要求「不要出现事件和 state.md 冲突」。这里的"冲突"有五种来源，逐条有规则。

### 5.1 规则 A：单一写者 + 原子替换（结构上不可能冲突）

只有 `StateWriter` 写 `state.json`，且永远是「写临时文件 → rename」；读方只读到完整的新/旧版本，不会读到事件写一半、轮询写一半的拼合文件。`state.md` 和 `state.json` 同一次 apply 后一起生成，不存在「md 是事件的、json 是轮询的」。

### 5.2 规则 B：按实体做 LWW + 单调序号，旧观察一律丢弃

内存模型按 `(section, key)` 存实体（如 `tickets:<id>`），每条实体带 `(observedAt, seq, source)`。apply 时：

- 每个观察带 `observedAt`（**本机观察到的时间**，不比较远端时间，避免时钟偏差）与可选 `eventId`（`TicketEvent.id`、`DeliveryEvent.event_id`、`JournaledEvent.seq`）。
- **乱序/重复**：`incoming.observedAt < current.observedAt` → 丢弃；相等 → 同 source 按 `eventId` 大者胜，异 source 时轮询（`store` 真源）胜。`eventId` 已在当前实体上见过的直接忽略（幂等）。
- **终态不可逆**：`merged/closed/failed/cancelled` 之后，携带更早 `observedAt` 的「运行中」事件被规则丢弃；`observedAt` 相同的，终态优先。需要复活由新的事件/新的 store 状态显式给出。
- 仅当 apply 改变了模型内容（hash 变化）才触发写盘、`seq += 1`、刷新该 section 的 `updatedAt` 与 `source`。**没有变化的观察不会产生一次新的 `updatedAt`**，读方看到的鲜度反映的是「最近一次真实变化或确认」。

### 5.3 规则 C：轮询 resync 是"对账"，不是"覆盖"

resync 在 writer 任务内部执行，顺序固定：

1. 先把队列里已到的观察全部 apply 完（drain）；
2. 再读 `BotStore`（真源）构造该 section 的完整快照，带 `storeVersion = max(各行 updated_at / result_revision / last_seq)`；
3. 只有 `storeVersion >= 当前 section.storeVersion` 时才替换；替换时**逐实体**比较 `observedAt`，不比当前新的实体保留当前值（例如 resync 读库瞬间之后刚 apply 的 worker 进度），并在下一轮 resync 再对齐；
4. resync 看到库中已不存在的实体：只有当该实体的 `observedAt` 不晚于 `storeVersion` 时才移除（否则是刚新建、库读还没看到，保留）。

这样无论事件和轮询谁先到、谁后到，最终都收敛到 store；中间也不会出现轮询把刚到的更新事件盖掉、或旧事件把轮询读到的新值盖掉的窗口。

### 5.4 规则 D：过期判定与读取方校验

- 每个 section 有 `updatedAt` 和 `freshForMs`（见 §2.2：工单/后台任务 45s、PR 60s、用户操作 0=不过期、心跳 24h）。阈值取「略大于轮询周期」，避免 30s 正常节奏误报 stale。
- 读方拿到的块头固定写：`generatedAt`、每个 section 的 `ageMs`（`now - updatedAt`）、以及 `stale: true|false`。规则：`ageMs > freshForMs` 或 `writeError != null` 超过 60s → `stale: true`。
- **读方必须校验**，不能把 stale 当最新：
  - 主会话 / 心跳：`stale` 的 section 不渲染成事实，而是注明「（该部分为 X 分钟前的旧快照，可能已变化，执行前请用 `bot_ticket_list` / `bot_task_list` / 交付查询工具核实）」；整份都 stale 或文件缺失/损坏 → 完全退回现状的实时拼接（`frontdesk::board` / `heartbeat::compose_prompt` 的原逻辑保留为 fallback）。
  - 后台任务 packet：只在新鲜时附上只读摘要。
- 读两次发现 `seq` 倒退（如外部回滚/旧文件被复制）：丢弃第二次结果，按 stale 处理。

### 5.5 规则 E：写失败降级

- 写临时文件失败、序列化失败、rename 失败：**旧文件保持原样**（rename 前旧文件完好；rename 本身原子），内存记 `writeError{at, message}`，下一次成功写时清除并整体覆盖。绝不写半份、绝不先截断再写。
- 启动时 `state.json` 解析失败或 `schemaVersion` 不认识：改名为 `state.json.corrupt-<ts>` 备份，标记为无快照，立即 resync 重建。
- 连续写失败导致文件 `generatedAt` 超龄：读方按规则 D 自动判 stale 并退回实时查询——**降级路径不依赖 writer 还活着**。
- 磁盘满/权限问题：只影响 `state.*`，不影响 `binder`/`BotStore` 等主流程；writer 记日志（`tracing::warn`），不 panic、不阻塞事件源。

### 5.6 规则 F：谁能写

| 角色 | 能写 state.* 吗 | 说明 |
| --- | --- | --- |
| `StateWriter`（引擎内，每 Bot 一个） | ✅ 唯一写者 | 事件与 resync 都经它 |
| 心跳会话 | ❌ | 心跳结果只能通过 `bot_heartbeat_submit` 落账，再由引擎发 `Fact(Heartbeat)`；心跳模型不能直接写状态文件 |
| 主会话 / 后台任务 / worker 模型 | ❌ | 只用只读工具或读到的提示块；要改状态必须走既有工具与权限 |
| 人 / 外部脚本手改 | ❌（改了也不生效） | 派生物，下次写即覆盖，读方按 `seq`/`generatedAt` 校验，必要时按 stale 退回实时查询 |
| UI / 看板 | ❌（不读它） | 看板与 Issue 详情继续直接读 store/RPC |

---

## 6. 读取方接入、时序与性能

### 6.1 接入点（改动很小）

- **主会话**：`crates/engine/src/bot/frontdesk.rs::prepare_turn`（harness 模式 wire 拼接）与 `crates/engine/src/bot/native.rs::tail_and_recall`（native 前台 tail）都改成「优先读 `state.json` 渲染 `<bot_state trust="data-only">` 块；stale/缺失则回退现有 `frontdesk::board`」。保持现有约束：只在 home chat、非斜杠命令、每轮开始时拼；只替换 board 那一段，`MessageOrigin` / `authorized` 的授权判断完全不动。
- **心跳**：`crates/engine/src/bot/heartbeat.rs::compose_prompt` 里自拼的 `<bot_board source="heartbeat">` 改为读同一快照（stale 回退）；`fingerprint` 可直接用快照 `seq` + section 更新时间的 hash，省掉每轮查库比较。心跳依旧只能 `submit`，不写快照。
- **后台任务**：`crates/engine/src/bot/prompt.rs::task_packet` 在启动时可选附上一小段（≤ 1.5 KiB）`state.md` 摘要（只含该 Bot 当前工单/任务计数与头条），让子任务知道全局；它不参与授权，也不回写。
- **看板 / Issue 详情**：不改。它们显示的是 store 实时数据，比快照权威。

### 6.2 与看板、Issue 详情、用户本轮原话的时序关系

优先级固定为：

**本轮用户原话（且授权） > 实时工具/store 查询 > 快照 > 历史对话/记忆。**

具体约定：

- 快照块头部写明「引擎在 `<generatedAt>` 生成的快照，只是背景；与用户本轮消息冲突时，以用户本轮消息为准；要执行动作前先用实时工具确认」。
- 用户刚刚在会话里说的（如「把 NIA-7 取消」）即使快照里还是 running，也以用户本轮原话为准；`prepare_turn` 拼装顺序也体现这一点：快照在用户消息之前或之后都标注为 data-only 背景，不覆盖用户原文。
- 快照与看板不一致时（窗口 ≤ 30s），看板（store）为准；快照在下一个事件或 resync 后跟上。
- 心跳没有用户原话，只依据快照 + 工具；快照 stale 时按规则 D 提示「需实时核实」而不是直接下结论。

### 6.3 性能与写入频率

- **读**：每次读一个 ≤ 32 KiB 文件 + JSON 解析，本机 SSD 上 < 1 ms，无需查 SQLite。主会话每轮 1 次、心跳每次 1 次；相比现在 `frontdesk::board` 每轮 4–6 次 store 查询（工单、计数、任务、项目池）反而更省。现有测试里 `board` 总长 < 600 字符的预算换成 `<bot_state>` 块后，正常情况 ≤ 6 KiB / ~2000 token 量级；用 section 摘要而非全量控制，上限硬控。
- **写**：单次 ≤ 32 KiB 临时文件 + rename，ms 级。合并节流 200ms（峰值 ≤ 5 次/秒），空载时 resync 内容不变不落盘 → 每 Bot 空载写 ≈ 0 次/天；繁忙时也只有事件真正改变模型内容才写。多 Bot 各自独立 writer，互不阻塞；写失败不阻塞事件源（有界队列）。
- **读写冲突**：读方无锁读完整文件（rename 原子）；不需要跨进程文件锁，因为当前引擎是单实例（见风险）。若同机同时起两个引擎指向同一 store，需在 writer 初始化时拿 `state.lock`（`fs2`/`flock`），拿不到则后者只读不写——列为 P1 防御项。
- **存储与隐私**：`state.json` / `state.md` 与 SOUL.md 同级同权限（本地明文），内容来自已有本地数据与用户原话摘要，不引入新的外发通道、不进 registry、不上同步；模型生成的 worker 摘要按已有 `escape_data`/`escape_prompt_data` 清洗并包裹在 `trust="data-only"` 标签内，防止提示注入借快照升级权限。

---

## 7. 分步实施建议

**P0（最小闭环，约 1 个 PR）**：`crates/bot/src/files.rs` 加 `state_json_path`/`state_md_path` 与原子写 helper；新增 `crates/engine/src/bot/state.rs`：`StateModel`、`Observation`、`StateWriter`（单任务、有界队列、节流、内容 hash 去重、规则 B/C/E 的纯函数核心 + 单测：乱序、重复、终态不可逆、resync 不比事件新、写失败保留旧文件）；supervisor 创建 writer 并每 30s 调 resync；接入事件：binder 工单、delivery/verified PR、用户输入/owner 操作、心跳结果；主会话两处读取替换为快照并保留 `board` 回退；`<bot_state>` 块带 `generatedAt`/`ageMs`/`stale`。
验收：单测覆盖规则 B/C/E；重启后 ≤ 30s 收敛；文件被删/损坏自动重建；stale 时主会话回退实时 board。

**P1**：worker watcher 的 `lastMessage`/`currentStep`、后台任务 `tail`/`recentLog` 入快照；`state.md` 渲染；心跳 `compose_prompt` 读快照、`fingerprint` 用快照；后台任务 `task_packet` 附摘要；`state.lock` 防同机双引擎；事件路径加 `tracing` 指标（apply 丢弃数、写失败、stale 命中）。

**P2**：外部只读消费（调试命令 / 桌面端只读展示，若需要）；`schemaVersion` 迁移策略；按 Bot 统计的快照大小与写频率压测；视需要把 state 作为更长期「事实流」模型的过渡（与 `docs/plans/2026-12-29-bot-issue-flow-redesign.md`、`2026-12-29-bot-outcome-driven-design.md` 的方向不冲突：快照是投影的物化缓存，真源仍是 store）。

---

## 8. 风险与取舍

- **时钟与时序**：只比较本机观察时间与 store 版本，不比较 PR provider 的远端时间戳，避开跨机时钟偏差；`observedAt` 同毫秒时按 source（poll > event）与 eventId 确定性排序，同输入必得同输出，可测。
- **30s 窗口**：事件丢失/进程被杀时，快照最多旧 30s（外加 stale 阈值）。可接受：读方被明确告知 `ageMs`/stale，且执行动作前有实时工具。
- **`freshForMs` 设得过小**会误报 stale、过大则过期数据被当新鲜；取「轮询周期 × 1.5」并做成常量表，靠指标调。
- **高度裁剪**：条目上限 20/10/5 与 32 KiB 总上限可能把较老但重要的工单挤掉；用 `truncated` 计数 + 提示走 `bot_ticket_list` 兜底，排序规则「等待人优先」保证最该看的在前。
- **重启后 seq 接续**：依赖旧文件可读；读不到就从 1 开始、`generatedAt` 新，读方以 `generatedAt` 为准，不会把旧缓存当新。
- **多引擎同目录**：当前部署是单引擎实例；P0 不处理，P1 加文件锁降级为只读，防未来 fork。
- **快照被模型当成权威**：靠标签（`trust="data-only"`）、头部时间与「冲突以用户本轮原话为准」的措辞、以及 stale 回退来控制；工具与授权路径完全不读快照，最坏情况也改不了任何状态。
- **不做的事**：不让模型写快照；不新增对外轮询请求（只用已有 store 与既有 PR watcher）；不改看板/Issue 详情数据通路；不改 SOUL.md/MEMORY.md 等 Bot 工作区文件。
