# 自动化与个人助理：定时任务、Heartbeat、Webhook 与动作权限

本文对照 Alma 的自动化与个人助理能力（通用定时任务、Heartbeat 自检、Webhook 入站、个人助理的三态动作权限/日预算/Today 汇总、静默哨兵），给出在 Nia 现有引擎、Bot 账本与界面上的改造方案。姊妹篇：[技能与扩展生态](./2026-12-25-skill-first-ecosystem.md)、[统一的 Needs you 模型](./2026-12-25-unified-needs-you.md)。

## 现状与缺口

| 能力 | Alma | Nia 现状（锚点） |
| --- | --- | --- |
| 用户可编排的定时任务 | `at` / `every` / `cron`，独立会话或回原会话，结果可发渠道，设置页有运行历史、Run now、默认 10 分钟超时 | 只有两类内部循环：[Bot Supervisor](../../crates/engine/src/bot/supervisor.rs)（`RECONCILE_INTERVAL` 30 秒巡检）与 Claude 进程内的 `ScheduleWakeup` / `CronCreate` 跟踪（[self_schedule.rs](../../crates/engine/src/self_schedule.rs)，随进程消失） |
| Heartbeat | 每 N 分钟读工作区 `HEARTBEAT.md` 自检，无事回 `HEARTBEAT_OK` 不打扰 | 无。Bot Supervisor 的 `QUIET_NUDGE_AFTER` 30 分钟是 Bot 内部催促，不是用户可写的自检清单 |
| 外部事件入站 | `alma webhook add --verify hmac\|github\|stripe\|slack\|token`，外部事件直接起任务，有投递日志 | 只有渠道入站（飞书 `crates/engine/src/bot/feishu*.rs`）；没有通用 HTTP 入口 |
| 动作权限 | 每个动作 `allow` / `ask` / `never`，`ask` 出审批卡，超时拒绝 | Bot 只有 `BotPolicy.access`（整体访问模式）与 `sandbox`（[bot.rs](../../crates/proto/src/bot.rs)）；没有按动作类别的三态 |
| 日预算 | 每个助理每日动作/花费上限，超出暂停并通知 | 无。Bot 只有 `max_concurrent_tickets` / `max_open_tickets` 并发上限 |
| 今日汇总 | Today：需要你、进行中、已完成、安静项 | 没有跨 Bot / 会话 / 自动化的「今天」聚合；侧栏只有单会话状态 |
| 静默哨兵 | `NO_REPLY` / `SILENT_REPLY` / `HEARTBEAT_OK` 约定，低噪声主动消息 | Bot 汇报一律 `queue_bot_notice`（[reporter.rs](../../crates/engine/src/bot/reporter.rs) → [doc_host.rs](../../crates/engine/src/doc_host.rs)），没有静默判定 |

结论：Nia 已有可复用的骨架——引擎自有循环（Supervisor）、SQLite 账本与增量迁移（[crates/bot/src/store.rs](../../crates/bot/src/store.rs)）、带租约与退避的 outbox、文档队列 `QueuedMessage`（[crates/doc/src/queue.rs](../../crates/doc/src/queue.rs)）、桌面通知 ping 模型（[desktop_notify.rs](../../crates/engine/src/desktop_notify.rs)）。缺的是一个**用户可编排的自动化域**：定义、计划、运行记录、触发源（计划 / 手动 / Webhook / Heartbeat）、以及把「结果」安全地送回会话或渠道的静默与权限约束。

## 不可协商原则

1. **定时与触发只归引擎**。计划、租约、超时、重试、幂等都在引擎进程里；进程退出后由账本恢复，不依赖任何 harness 的内存定时器。Claude 的 `ScheduleWakeup` 继续留在进程内，不自动提升为自动化（无法验证用户意图，见「对历史的影响」）。
2. **一次自动化运行 = 一次正常的会话轮次**。不发明新的执行器：运行目标是一个已有会话或新建的普通 `Chat`，投递通过 `doc_host` 队列，超时通过现有 `interrupt_chat` 路径。这样所有 harness、移动端只读视图、同步、休眠都自动兼容。
3. **静默由引擎判定，不信 prompt**。哨兵是模型输出，但「不说话」的后果（不通知、不置未读、不进入 Needs you）只能由引擎根据运行状态与文本做最终决定。
4. **本地优先、密钥不出本机**。Webhook 的签名密钥、渠道凭据只存在本机账本（仿照 `ChannelBinding::app_secret` 不序列化、不同步）。relay 只做路由与限流，验签在拥有该端点的引擎上做。
5. **旧端安全降级**。新 RPC 方法、能力位、proto 字段一律加法；旧引擎不认识的自动化账本文件留在磁盘不被触碰；旧客户端看不到入口但数据不丢。
6. **新增能力先走 CLI / skill，不扩 MCP 工具表**（见姊妹篇）。

## 总体结构

- **领域 crate：`crates/automation`**（新）。纯逻辑 + 账本，不依赖引擎运行时：`schedule.rs`（`at` / `every` / `cron` 解析与下一次触发计算，IANA 时区）、`store.rs`（SQLite 账本、迁移、租约）、`run.rs`（运行记录状态机）、`silent.rs`（哨兵判定）、`webhook.rs`（验签、重放窗口、去重）。
- **引擎：`crates/engine/src/automation/`**（新）。与 `crates/engine/src/bot/` 平级：
  - `supervisor.rs`：独立循环，周期 5 秒（比 Bot Supervisor 的 30 秒密，因为 `at` 任务需要准点）；每轮 `tick`：到期计划 → 认领 → 派发 → 超时检查 → 结果回收 → 投递 outbox。与 Bot Supervisor 共用进程内取消令牌，引擎退出时优雅停止。
  - `runner.rs`：创建/复用会话、投递消息、监听轮次结束或等待状态、到点中断。
  - `delivery.rs`：把运行结果送往目标（原会话 / 新会话 / 渠道绑定），复用 `crates/bot/src/channel.rs` 的出站适配器与退避策略。
  - `webhook.rs`：接入 relay 转发进来的 HTTP 请求（或本机回环监听，见下）、验签、映射到自动化。
  - `heartbeat.rs`：读取 `HEARTBEAT.md`、构造自检轮次、判定 `HEARTBEAT_OK`。
  - `today.rs`：聚合 Today（纯派生，不落表）。
- **账本：`<profile store_root>/automations.sqlite3`**。与 `bots.sqlite3` 并列，独立文件的原因：自动化不依赖 Bot、删 Bot 不影响自动化；K/V 体积小、迁移边界清晰。Bot 相关的动作权限与 Today 扩展落在 `bots.sqlite3` 的增量列/表（见迁移）。
- **proto：`crates/proto/src/automation.rs`**（新）+ `bots` 的加法字段；RPC 常量加在 `crates/rpc/src/lib.rs` 的 `methods`；能力位加在 `crates/proto/src/workspace.rs`。

## 领域模型

### Automation（自动化定义）

```rust
struct Automation {
    id: String,                 // "au_<ulid>"
    name: String,
    enabled: bool,
    schedule: Schedule,
    prompt: String,             // 发给会话的正文；支持 {{trigger}} 等只读占位
    target: RunTarget,
    delivery: ResultDelivery,
    timeout_ms: i64,            // 默认 600_000（10 分钟），上限 3_600_000
    overlap: OverlapPolicy,     // Skip（默认）| Queue
    origin: AutomationOrigin,   // User | Skill { name } | Template
    device_id: String,          // 拥有并执行的设备
    created_at: i64, updated_at: i64,
    next_run_at: Option<i64>,   // 仅对未暂停的周期任务有意义
}

enum Schedule {
    At { at_ms: i64 },
    Every { every_ms: i64, anchor_ms: i64, jitter_ms: i64 }, // every_ms 下限 60_000
    Cron { expr: String, tz: String },                       // 标准 5 段；tz 为 IANA 名，缺省用本机
}

enum RunTarget {
    NewChat { space_id: Option<String>, project: Option<String>, harness: Option<String>, model: Option<String>, title: Option<String> },
    ExistingChat { chat_id: String },
}

enum ResultDelivery {
    Origin,                      // 默认：发在运行的会话里，会话本身通知
    Silent,                      // 只在历史里留结果，不主动通知
    Channel { binding_id: String, target: String },
}
```

语义约定：

- `At` 是一次性的，运行后 `next_run_at = None`；可在历史里「再次运行」或「复制为周期」。
- `Every` 以 `anchor_ms` 为锚计算槽位 `anchor + k*every`。设备睡眠错过多个槽位时**只补一次**（最近一个已过槽位），其余记为 `Skipped`（原因 `missed_while_asleep`），不补跑风暴。
- `Cron` 同样合并错过的槽位；夏令时回退导致的重复本地时间只触发一次（按 UTC 去重）。
- `NewChat` 每次运行建一个新 `Chat`，`Chat` 新增加法字段 `automation_id: Option<String>`、`origin_kind: Option<String>`。这类会话不进入普通列表的「需要你」默认排序（见姊妹篇），但可搜索、可固定；`ExistingChat` 投递到目标会话的队列，消息带 `QueuedMessage` 新增字段 `provenance`（见下）。
- `ExistingChat` 目标会话正在跑轮次时，按现有 `hold_for_turn_end = true` 排队，不中途 steer。

### AutomationRun（运行记录）

```rust
struct AutomationRun {
    id: String,                 // "run_<ulid>"
    automation_id: String,
    scheduled_for: i64,
    trigger: RunTrigger,        // Schedule | Manual | Webhook { delivery_id } | Heartbeat
    status: RunStatus,          // Queued | Running | Succeeded | Failed | TimedOut | Cancelled | Skipped | Quiet
    chat_id: Option<String>,
    message_id: Option<String>, // 投递到会话的消息 id
    started_at: Option<i64>, finished_at: Option<i64>,
    duration_ms: Option<i64>,
    summary_excerpt: Option<String>, // 最多 240 字，展示用
    error: Option<String>,      // 机器可读 code + 一句人话
    delivered: Option<DeliveryOutcome>,
    attempt: u32, lease_owner: Option<String>, lease_expires_at: Option<i64>,
}
```

`RunStatus` 里 `Quiet` 是「成功但模型回了哨兵且无副作用」的终态（见静默哨兵），在历史里与 `Succeeded` 同组、灰色显示。

租约沿用 Bot 调度器的写法（[scheduler.rs](../../crates/engine/src/bot/scheduler.rs)、`crates/bot/src/store.rs` 的 `DISPATCH_*` 常量）：认领时写 `lease_owner`（`<device>:<boot>:<worker>`）与 `lease_expires_at = now + 60s`，运行中每 20 秒续租；引擎启动时扫描 `Running` 且租约过期的记录，标 `Failed{code:"engine_restart"}` 并对 `ExistingChat` 目标发一条说明、对 `Channel` 投递走 outbox 通知，**不自动重跑**（避免副作用重复；`NewChat` 的 `Queued` 记录可以安全重投，因为消息尚未发出）。

幂等：`(automation_id, scheduled_for, trigger)` 唯一索引，调度器认领用 `INSERT OR IGNORE` + `UPDATE ... WHERE status='Queued'` 的 CAS；手动「Run now」生成独立 `scheduled_for = now`，不受唯一约束阻挡。

### 并发与上限

- 全局同时运行上限默认 2（`NIA_AUTOMATION_MAX_PARALLEL` 可覆盖），每个自动化自身同时最多 1 个（`overlap: Queue` 时排队，`Skip` 时记 `Skipped{overlap}`）。
- 队列深度上限 100，超出拒绝并通知一次。
- 超时：`runner` 在 `timeout_ms` 到点后调用现有中断路径（等同 `INTERRUPT_CHAT`）终止轮次，标 `TimedOut`，结果投递可带已产出的部分摘要。

### Webhook 端点

```rust
struct WebhookEndpoint {
    id: String,                 // "wh_<ulid>"，出现在 URL 路径里
    automation_id: String,
    verify: WebhookVerify,      // Hmac { header, prefix, algo: Sha256 } | Github | Stripe | Slack | Token
    secret: String,             // 仅本机；不序列化进同步、不进日志
    token_hash: String,         // path token 的 SHA-256，relay 侧只存它的哈希用于路由鉴权
    enabled: bool,
    max_body_bytes: u32,        // 默认 1 MiB
    replay_window_ms: i64,      // 默认 300_000
    created_at: i64, updated_at: i64,
}
```

入站路径两种：

1. **本机回环**（默认，零依赖）：引擎在本机监听一个仅绑定 `127.0.0.1` 的随机端口上的 `/hooks/{endpoint_id}`，适合本机脚本、CI runner、同机服务调用。URL 与 path token 只在设置页展示。
2. **经 relay**（需要外网可达时，`capability webhook-ingress-v1`）：relay 新增 `POST /hooks/{endpoint_id}/{token}`。relay 只做三件事：校验 `token` 的哈希与端点注册信息匹配、限流（每端点 60 次/分钟）、把请求原始方法/受限头集合/原始 body 通过现有设备加密通道转发给拥有该端点的引擎。**签名头与 body 保持原样**，验签在引擎用本机 `secret` 完成。relay 不存 secret、不存 body，只存 `{endpoint_id, token_hash, room_id, device_id, enabled}` 的注册行，以及 24 小时去重用的 `delivery_id` 哈希。
   - 注册时机：引擎创建端点时调用 relay 注册接口（经设备通道上行，复用现有 relay 鉴权）；删除或停用时注销；relay 若尚未升级，注册失败只警告，本机回环仍可用。
   - 验签算法：`Github` = `X-Hub-Signature-256: sha256=<hex>`；`Stripe` = `Stripe-Signature: t=<ts>,v1=<hex>` 且校验时间戳；`Slack` = `X-Slack-Signature` + `X-Slack-Request-Timestamp` 拼 `v0:{ts}:{body}`；`Hmac` 用户指定头与前缀；`Token` = `Authorization: Bearer <token>` 或 `X-Nia-Token`。全部常量时间比较。
   - 去重与重放：`(endpoint_id, delivery_id)` 唯一，`delivery_id` 取平台头（`X-GitHub-Delivery`、`Stripe-Signature` 里的 `t`+正文哈希）或 `Hmac`/`Token` 下的 body 哈希；超出 `replay_window_ms` 的 Slack/Stripe 时间戳拒绝。
   - 触发：命中后创建一次 `AutomationRun{trigger: Webhook}`，把受限的请求摘要（方法、路径、命中头白名单、解析后的 JSON 或截断为 64 KiB 的正文）作为 `{{trigger}}` 注入 prompt；不把请求头原样全部塞进 prompt（防注入）。
   - 响应：入站请求同步返回 `202 Accepted`（带 `run_id`）或 `401` / `404` / `409`（重复投递） / `413`。失败 5 次内的重复投递交引擎侧 `webhook_deliveries` 表记录，投递日志即这张表。

### Heartbeat

工作区级（不绑 Bot）的受控自检。配置存在 `automations.sqlite3` 的单行 `heartbeat` 表：

```rust
struct HeartbeatConfig {
    enabled: bool,              // 默认 false，升级后不自动开启
    every_ms: i64,              // 默认 1_800_000（30 分钟），下限 300_000
    active_hours: Option<ActiveHours>, // { start_minute, end_minute, tz }；跨午夜允许
    harness: Option<String>, model: Option<String>, space_id: Option<String>,
    last_run_at: Option<i64>,   // 跨重启的节流
}
```

- 文件：`<workspace>/HEARTBEAT.md`（一个稳定工作区，见 ADR 0003）。不存在或只有标题/空行时，调度器跳过并记一次 `Skipped{no_file}`，**不唤醒模型**。
- 每次心跳复用一个专属 `Chat`（`origin_kind = "heartbeat"`，标题「Heartbeat」，被列表折叠），以 `hold_for_turn_end = true` 投递一条固定模板：「读取工作区 `HEARTBEAT.md`，按其中清单逐项检查；无新增需处理事项时只回复 `HEARTBEAT_OK`，不要输出其他文字。」
- 额外注入现成的只读上下文：Bot 账本的待处理 Need 计数、未读渠道数、过去 24 小时失败自动化次数（可选开关），减少模型工具往返。
- 判定：轮次正常结束且最终文本去除空白与前后标点后**只含** `HEARTBEAT_OK`，且该轮没有任何写类工具调用记录（引擎能看到 harness 工具事件）→ 运行标 `Quiet`，不写未读、不通知、不产生通知条；否则视为有事项，按一次普通轮次留在该心跳会话里（未读 + 可选通知）。
- 活动时段外不触发；睡眠错过的槽位只补一次；`last_run_at` 落库避免重启后立刻重跑。

### 静默哨兵

约定三种（继承 Alma，大小写不敏感，允许被代码块或反引号包裹）：

| 哨兵 | 用于 | 含义 |
| --- | --- | --- |
| `NO_REPLY` | 自动化运行 / 渠道入站回复 / Bot 主会话 | 无需回应，完全静默 |
| `SILENT_REPLY` | 同上，明确「处理了但不必说话」 | 记入历史，折叠显示，不通知 |
| `HEARTBEAT_OK` | 仅 Heartbeat | 自检无事项 |

落地位置在引擎的交付/通知边界，不在模型侧：

- `crates/automation/src/silent.rs`：`classify(text) -> ReplyVisibility { Visible, Silent(SilentKind) }`。规则：去掉首尾空白与常见包裹后等于哨兵（可带句末标点）才算静默；**哨兵之外还有任何实质文字就不算静默**（避免吞掉正文）。
- 生效点一：自动化 `ResultDelivery::Origin/Silent` 与渠道出站——[`crates/engine/src/bot/reporter.rs`](../../crates/engine/src/bot/reporter.rs) 的 `report_result` 与 Bot 渠道出站前调用 `classify`，静默时只更新运行状态，不发消息。`delivery: Channel` 静默时也不向外部渠道回帖。
- 生效点二：桌面通知——静默运行结束不触发 `Ping::Done`。实现上给 `desktop_notify` 的 `SessionNotificationState` 增加一个「本轮输出为静默哨兵」的输入，不让 `last_completed_turn` 推进通知。
- 生效点三：`QueuedMessage`/消息记录里保留原始哨兵文本但打 `silent: true` 标记（消息结构加法字段），UI 折叠成一行「已处理，未回复」，用户可展开看到原文。
- 不生效的地方：用户亲自在普通会话里提问时的回复不启用哨兵（用户在和模型对话，不能让模型「决定不说」）；Bot 的 `Need`、审批卡、失败告警永不静默。

### 个人助理：三态动作权限、日预算、审批卡、Today

Nia 的 Bot 已经是「主会话 + 后台派单」（见 `2026-12-24-bot-frontdesk.md`），这里只借 Alma 缺的三件。

**三态动作权限**加在 `BotPolicy`（`crates/proto/src/bot.rs`）上，加法字段：

```rust
struct BotPolicy {
    // ...现有字段
    actions: ActionPolicy,      // 缺省空 = 沿用现有行为
}
struct ActionPolicy {
    rules: Vec<ActionRule>,     // 后面的规则覆盖前面的；无匹配走 default
    default: ActionMode,        // 默认 Allow（升级后与今天一致）
}
struct ActionRule { class: ActionClass, mode: ActionMode } // Allow | Ask | Never
enum ActionClass {
    ReadRepo, WriteRepo, RunShell, GitCommit, GitPush, OpenPullRequest,
    MergePullRequest, NetworkFetch, SendExternalMessage, ModifyAutomation, Unknown,
}
```

- 分类：由 `crates/engine/src/bot/actions.rs` 把 worker / 主会话发起的工具调用映射到 `ActionClass`（Claude 的 `Bash` 按命令特征进一步拆 `git push`、`gh pr merge`、`curl` 等；其他 harness 走各自工具名表，不认识的一律 `Unknown`）。
- 执行位置：引擎在工具调用授权点判断，而不是在 prompt 里劝。`Never` → 直接拒绝并回给模型一条拒绝说明；`Ask` → 不执行，生成一张审批卡（见下），轮次停在等待状态（复用 `SessionWaiting` / `WaitingKind::Other` 并带 `label: "approval:<class>"`），超时（默认 10 分钟）按拒绝处理，**fail closed**；`Allow` → 放行。
- 升级默认值：`rules` 为空、`default: Allow` 等于今天的行为，旧 Bot 不受任何影响。
- 主会话同样受限：精简模式下主会话只能调 `mcp__nia__bot_*`，这些工具的 `ModifyAutomation` 类可按配置变为 `Ask`/`Never`。

**审批卡**：`Ask` 产生一个 `ApprovalRequest { id: "ap_<ulid>", bot_id, ticket_id?, chat_id, action_class, summary, args_excerpt, created_at, expires_at, status: Pending|Approved|Denied|Expired }`，落在 `bots.sqlite3` 的新表 `approval_requests`。它在 Bot 主会话里渲染成卡片（复用现有 `input` 类消息的卡片形态），同时是 Needs you 的一条（见姊妹篇），也可以经渠道绑定发到飞书卡片上「允许 / 拒绝」。批准后引擎把结果回灌给等待中的 worker 继续；拒绝或过期则回拒绝说明。`ApprovalRequest` 是幂等状态机，重复点击只生效一次。

**日预算**：每个 Bot 可配 `Budget { daily_runs: Option<u32>, daily_tickets: Option<u32>, daily_external_sends: Option<u32>, daily_cost_micros: Option<u64> }`（加法字段 `BotPolicy.budget`，全 `None` 表示不限）。计数落在 `bots.sqlite3` 的新表 `budget_usage(bot_id, day, kind, count, micros)`，`day` 按本机时区的 `YYYY-MM-DD`。超限时：新派单与新渠道外发被拒绝（工单进入 `Todo` 并标 `BudgetExhausted` 原因，不反复重试），向主会话通知一次；次日自动恢复。花费用 harness 上报的用量估算（已有 token 用量来源），拿不到时 `daily_cost_micros` 只按可用数据算并在 UI 标注「估算」。

**Today 汇总**：纯派生 RPC `GET_TODAY`（选项 `bot_id` 或全工作区），由 `crates/engine/src/automation/today.rs` 汇总四组：

| 分组 | 来源 |
| --- | --- |
| 需要你 | 见 [统一的 Needs you 模型](./2026-12-25-unified-needs-you.md)：待回答、审批卡、工单 `Need`、失败自动化 |
| 进行中 | 运行中的自动化运行、Running 工单、Working 会话 |
| 已完成 | 今天结束的 `Succeeded` 运行（含 `Quiet` 折叠计数）、`Done` 工单、今天完成且已读的会话 |
| 安静 | 今天的 `Quiet`/`Skipped` 运行计数，默认折叠，点开看列表 |

不落新表，按需查询各账本；桌面端与移动端共用同一份结构。

## RPC 与 CLI

能力位（`crates/proto/src/workspace.rs`）：`AUTOMATION_V1 = "automation-v1"`、`HEARTBEAT_V1 = "heartbeat-v1"`、`BOT_ACTIONS_V1 = "bot-actions-v1"`、`WEBHOOK_INGRESS_V1 = "webhook-ingress-v1"`（relay 侧）。

RPC 方法常量（`crates/rpc/src/lib.rs` 的 `methods`，引擎处理器在 `crates/engine/src/rpc.rs`，跨设备转发加入现有 `forwardable` 名单）：

| 方法 | 说明 |
| --- | --- |
| `WATCH_AUTOMATIONS` / `LIST_AUTOMATIONS` | 流式/一次列出定义与 `next_run_at` |
| `CREATE_AUTOMATION` / `UPDATE_AUTOMATION` / `DELETE_AUTOMATION` | 校验 `Schedule`、prompt 长度、目标会话存在性；`UPDATE` 带 `updated_at` 做乐观并发 |
| `RUN_AUTOMATION_NOW` | 排队一次手动运行，返回 `run_id` |
| `WATCH_AUTOMATION_RUNS` / `CANCEL_AUTOMATION_RUN` | 历史分页（默认 50 条，可翻页）；取消 `Queued` 或中断 `Running` |
| `WATCH_WEBHOOKS` / `CREATE_WEBHOOK` / `DELETE_WEBHOOK` / `ROTATE_WEBHOOK_SECRET` | `secret` 只在创建/轮换的回执里出现一次，其余查询只回 `secret_hint` |
| `WATCH_HEARTBEAT` / `UPDATE_HEARTBEAT` / `RUN_HEARTBEAT_NOW` | 状态含 `HEARTBEAT.md` 是否存在与修改时间 |
| `GET_BOT_TODAY` / `RESPOND_BOT_APPROVAL` | 审批卡响应：`approve` / `deny`，带 `request_id` |
| `UPDATE_BOT_ACTION_POLICY`（或并入现有 `UPDATE_BOT`） | 改三态规则与预算 |

CLI（`crates/cli`，同时是 skill 的执行总线）：

```
nia automation add --name "早报" --cron "0 9 * * 1-5" --tz Asia/Shanghai --new-chat --prompt "总结昨天合并的 PR"
nia automation add --every 2h --chat <chat-id> --prompt "检查部署状态"
nia automation add --at "2026-12-26T09:00:00+08:00" --prompt "..."
nia automation list|show|enable|disable|run|runs|cancel|rm
nia webhook add --automation <au-id> --verify github --path-token <auto>
nia webhook add --automation <au-id> --verify hmac --header X-Signature --prefix sha256=
nia webhook add --automation <au-id> --verify token
nia heartbeat show|enable|disable|run
nia today [--json]
nia approval list|approve <id>|deny <id>
```

全部支持 `--json`、稳定退出码（0 成功；2 参数错误；3 未找到；4 冲突/已处理）、在 agent shell 里通过现有 `NIA_RUN_FILE` / `NIA_MCP_URL` 通道工作（`crates/mcp/src/cli.rs` 的 `run_tool_command` 模式）。不新增 MCP 工具，agent 通过 CLI 使用自动化，提示词里的技能（见姊妹篇）教它怎么用。

## 执行流程

```
automation supervisor tick (每 5s)
  → 心跳节流检查（active_hours / HEARTBEAT.md / last_run_at）
  → 到期扫描：enabled 且 next_run_at <= now → 生成 Queued run（幂等 INSERT OR IGNORE）
  → 认领：全局与单自动化并发上限内 CAS 到 Running，写租约，推进 next_run_at
  → 派发：NewChat 建会话；ExistingChat / 心跳投递到 doc_host 队列（hold_for_turn_end）
  → 监听：轮次完成 → classify 最终输出 → Quiet / Succeeded / Failed（harness 报错）
        等待输入或审批 → 运行保持 Running 直到超时；超时 → 中断 → TimedOut
  → 结果投递：Origin 已在会话里；Channel 走 outbox（复用退避 30s*2^n，最多 5 次）；Silent 只记
  → 回收：释放租约，写 finished_at / duration / summary_excerpt；同事务推进 automation 状态
```

- 引擎重启：读账本恢复 `Queued`、把过期 `Running` 标 `Failed{engine_restart}`、重置租约字段；心跳与周期任务从 `next_run_at` 续上。
- 停机期间错过的槽位：醒来后的第一次 tick 用上面「只补一次」规则处理。
- 与 Bot Supervisor 互不阻塞：自动化不动 Bot 的队列表与 `bots.sqlite3`（除动作权限/预算/审批表的读取）。

## 界面

- **设置 → 自动化**（新页 `apps/zgx/ui/screens/settings/automations.luau`）：列表（名称、计划的人类可读描述、下次运行、开关、Run now、更多）；新建对话框按「一次性 / 周期 / Cron」分标签，目标选「新会话 / 已有会话 / 渠道」；右侧或弹层是运行历史（时间、触发源、耗时、状态、打开会话、错误摘要）。没有 `automation-v1` 能力时不显示入口。
- **Heartbeat 卡片**（同页顶部）：开关、间隔、活动时段、`HEARTBEAT.md` 状态与「编辑文件」按钮（打开编辑器，或在新会话里打开）。
- **Webhook 区块**（自动化详情或独立子页）：端点列表、复制 URL、轮换密钥（只显示一次）、最近投递日志（来自 `webhook_deliveries`）。
- **静默折叠**：自动化会话与心跳会话里静默轮次折叠为一行「已处理，未回复」，点击展开。
- **Bot 设置 → 动作与预算**（`apps/zgx/ui/screens/bots/settings_tab.luau` 新增一块）：按动作类别选允许 / 询问 / 禁止；预算四个数字框留空为不限；今日用量。
- **Bot 主页的审批卡**与 **Today 面板**（Bot 主界面顶部或侧栏摘要）：三组数字 + 展开列表，数据来自 `GET_BOT_TODAY`。
- 移动端（`crates/mobile` + Swift/Kotlin）：只读的自动化运行列表、Today 摘要、审批卡「允许/拒绝」两个按钮，经 `crates/mobile` 现有 RPC 通道。

## 升级、迁移与对历史的影响

| 项 | 升级时 | 旧端 / 回滚 | 历史数据 |
| --- | --- | --- | --- |
| `automations.sqlite3` | 首次启动引擎时 `CREATE TABLE IF NOT EXISTS` 建表；若文件已存在只按 `PRAGMA table_info` 补列（沿用 `crates/bot/src/store.rs` 的增量迁移风格） | 旧引擎完全不读这个文件，留在原地；回滚后再升级原样可用 | 无旧数据 |
| `bots.sqlite3` | 加表 `approval_requests`、`budget_usage`、`webhook_deliveries`；`bots` 表加可空列 `actions_json`、`budget_json` | 旧引擎的查询按列名读取，忽略新增列；新表不被触碰 | 旧 Bot 的 `actions_json`/`budget_json` 为空，解析为 `default: Allow` / 全不限 = 今天的行为 |
| proto | `Automation`、`AutomationRun`、`WebhookEndpoint`、`ApprovalRequest` 新类型；`BotPolicy` 加 `actions`、`budget` 带 `#[serde(default)]`；`Chat` 加 `automation_id`/`origin_kind`；`QueuedMessage` 加 `provenance`、`silent` 均默认缺省 | 旧客户端忽略未知字段；序列化时 `skip_serializing_if` 缺省值避免噪音；新枚举带 `#[serde(other)] Unknown` | 旧会话、旧消息、旧工单、旧运行记录零改动；`GET_TODAY` 对历史只要「今天」的，不回填 |
| 能力协商 | 新客户端看到 `automation-v1` 才显示自动化入口；`bot-actions-v1` 才显示动作与预算块 | 旧引擎不声明能力，新客户端隐藏入口；对旧引擎发新 RPC 会得到未知方法 | 旧客户端看不到自动化，但 Bot 主会话里审批卡若出现会作为普通消息展示（不破坏渲染） |
| Webhook 与 relay | 本机回环不需要 relay 升级；外部可达需要 relay 上线 `/hooks/*` 且 `webhook-ingress-v1` | relay 未升级时设置页提示「仅本机可用」；回滚 relay 后已注册外部端点失效但本机 URL 仍可用 | relay 只多一张注册表与 24h 去重表，不迁移旧表 |
| Claude 进程内定时 | 保持原样，不导入为 Automation | — | `ScheduleWakeup`/`CronCreate` 的会话照旧；用户要长期保留就手动建一条自动化 |
| 心跳 | 升级后默认关闭 | — | `HEARTBEAT.md` 用户自己写，升级不创建 |
| 哨兵 | 只对自动化 / 心跳 / Bot 汇报生效；历史消息不重新判定 | 旧引擎会把带哨兵文字的回复当普通文本显示（可见但无害） | 不需要迁移旧消息；已存在的 Bot 汇报行为不变，除非模型自发输出哨兵 |
| 通知 | 静默运行不触发 `Ping::Done`；`SessionNotificationState` 结构只在引擎内部变 | 旧引擎照旧通知 | 用户通知偏好文件（`ui-settings.json`）不改键名 |

回滚顺序建议：先回滚客户端（入口消失、数据留存），再回滚引擎；relay 可独立回滚，只影响外部 webhook 端点。

## 测试与验收

纯逻辑放 `crates/automation` 单测（`scripts/dev.sh test automation`）：

- `schedule`：`at` 过期为一次性；`every` 锚点、抖动范围、每 60 秒下限、跨睡眠合并补一次；`cron` 5 段、IANA 时区、夏令时回退/前进、跨日期；非法表达式给出可读错误。
- `silent`：精确哨兵、带句末标点、带反引号/代码块、哨兵后还有正文（不算静默）、大小写；空字符串。
- `webhook`：五种验签的向量测试（含篡改 body、错时间戳、错前缀）、重放窗口、去重键稳定、超 body 上限。
- `store`：幂等唯一索引、CAS 认领竞争（两线程争一条 run 只一个成功）、租约过期恢复、迁移从空库与从上一版库各一次。

引擎集成（`scripts/dev.sh bin automation ...`）：

- 到期 → 新会话 → 正常结束：`Succeeded`、会话可见、`automation_id` 正确。
- 超时：模型卡住 → 10 分钟（测试里调短）后被中断 → `TimedOut`、会话里能看到被中断的轮次。
- 静默：模型只回 `HEARTBEAT_OK` 且无写工具 → `Quiet`、无通知 ping、会话里一行折叠消息。
- 心跳活动时段外与 `HEARTBEAT.md` 缺失 → `Skipped`，不启动 harness（用 mock harness 计启动次数）。
- `Ask` 动作 → 审批卡出现 → 批准后 worker 继续；超时 → 拒绝；重复点击幂等。
- 预算超限 → 新派单被拒、通知一次、次日恢复（注入时钟）。
- 引擎重启恢复：`Queued` 被拾起、`Running` 过期标失败不重跑。
- `ExistingChat` 目标正在跑轮次 → 消息排队到轮次结束而非 steer。

界面：`scripts/dev.sh ui automations` 新 fixture（英文 locale + `test_english`），覆盖列表、新建、运行历史、静默折叠；Luau 客户端类型（`apps/zgx/ui/account/sessions.luau` 等）在字段缺省时的兼容渲染。

## 分阶段实施

| 阶段 | 内容 | 产出 |
| --- | --- | --- |
| P0 定时任务内核 | `crates/automation`（schedule/store/run/silent）+ 引擎 supervisor/runner + `automation-v1` RPC + 最小设置页（列表/新建/Run now/历史） | 用户能建 `at`/`every`/`cron`，新会话或已有会话执行，10 分钟超时，重启恢复 |
| P1 静默与投递 | 哨兵判定接入结果投递与桌面通知；渠道结果投递走 outbox；消息 `provenance`/`silent` 折叠 | 低噪声；自动化结果能回飞书 |
| P2 Heartbeat | `HEARTBEAT.md` 读取、配置、专属会话、`Quiet`、活动时段 | 工作区自检 |
| P3 Webhook | 本机回环监听 + `webhook-v1`；relay `/hooks/*` + `webhook-ingress-v1`；投递日志与去重 | 外部事件起任务 |
| P4 个人助理 | 三态动作权限、审批卡、日预算、Today 汇总、Bot 设置块、移动端只读与审批 | Bot 具备可授权的自主性 |

P0–P2 可并行于其他工作；P3 的 relay 改动要先于外部可达上线；P4 依赖姊妹篇 Needs you 模型里审批卡对应的条目类型。

## 风险与取舍

- **准时性**：本机引擎休眠时不保证准点，醒来只补一次；不承诺云端级 SLA，设置页计划描述里明说「设备休眠期间错过的运行合并为一次」。
- **哨兵误判**：模型可能把哨兵写在长文末尾。判定要求「除哨兵外无实质内容」，宁可多通知一次也不吞正文。
- **审批卡阻塞**：`Ask` 会让 worker 停在等待状态；默认规则是空（全允许），由用户自己收紧；等待有 10 分钟上限，过期按拒绝。
- **花费估算**：`daily_cost_micros` 依赖 harness 用量上报，缺失时是下界估计，UI 标注。
- **relay 攻击面**：`/hooks/*` 是无登录入口，靠 32 字节随机 path token + 限流 + 引擎侧验签三层；不保存 body，签名头原样转发。
- **不做**：不做跨设备分布式调度（自动化归属单台设备）、不做 failure 自动重试（除渠道投递网络失败的 outbox 重试）、不把 `ScheduleWakeup` 迁移成自动化、不做 cron 秒级精度（最小粒度为分钟）、不做 webhook 反向调用外部 API 的「出站 webhook」。
