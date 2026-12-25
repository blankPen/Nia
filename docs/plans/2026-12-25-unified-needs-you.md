# 统一的 Needs you 模型

本文对照 Alma 的 Needs you 做法（只收必须人处理的事：阻塞提问、审批、CI 失败、等回帖；完成未读不算；Dock、iOS、Android、通知同源计数），给出 Nia 的单一判定源设计。姊妹篇：[自动化与个人助理](./2026-12-25-automation-personal-assistant.md)、[技能与扩展生态](./2026-12-25-skill-first-ecosystem.md)。

## 现状：同一件事五处在算，而且口径不同

| 位置 | 怎么算「需要你」 | 锚点 |
| --- | --- | --- |
| 协议层指标 | `ChatIndicator::AwaitingInput` 等六态由会话状态与 `SeenMarks` 派生 | [crates/proto/src/entities.rs](../../crates/proto/src/entities.rs) `ChatIndicator`、`chat_indicator` / `indicator_from` |
| 纯逻辑排序 | `Indicator`、`SESSION_STALE_MS = 45_000`、`effective_indicator`、`display_status`、`attention_rank`（AwaitingInput 0、Errored 1、Working 2…）；`sort_active` 刻意只按最近活动排 | [crates/proto/src/view.rs](../../crates/proto/src/view.rs) |
| 桌面侧栏 | `NEEDS_YOU = { input, approval, failed, limited, woke }`，`UNDER_WAY = { working, connecting, waiting }` | [apps/zgx/ui/screens/shell/activity.luau](../../apps/zgx/ui/screens/shell/activity.luau)、[apps/zgx/ui/ds/status.luau](../../apps/zgx/ui/ds/status.luau) |
| 桌面宿主 | `ChatIndicator` 映射为 `working / input / failed / done`；`ask_kind` 把最后一条 `input` 分区为 `approval` 或 `question` | [apps/zgx/src/sessions.rs](../../apps/zgx/src/sessions.rs)、[apps/zgx/src/chat.rs](../../apps/zgx/src/chat.rs)（`is_approval` / `ask_kind`） |
| 移动端 | Android「Needs you」筛选**只数 `AWAITING_INPUT`**；行标签也只在 `AwaitingInput` 时写「Needs you」 | [apps/android/.../SessionsScreen.kt](../../apps/android/app/src/main/java/sh/nia/android/ui/SessionsScreen.kt)、[crates/mobile/src/layout/rows.rs](../../crates/mobile/src/layout/rows.rs) |
| 桌面通知 | `ping_since(prev, send_pending)`：→Errored 发 Attention，→AwaitingInput 发 Request，新 `last_completed_turn` 发 Done；`DONE_SETTLE = 2s` | [crates/engine/src/desktop_notify.rs](../../crates/engine/src/desktop_notify.rs) |
| Bot 收件箱 | 工单 `Need`（Input/Approval/Review/Unblock/External）→ `InboxItem`；桌面 Bot 页单独一份 | [crates/proto/src/bot.rs](../../crates/proto/src/bot.rs) `InboxItem`、[crates/engine/src/bot/reporter.rs](../../crates/engine/src/bot/reporter.rs) |
| Dock / 角标 | 没有统一角标 | — |

由此产生的具体问题：

- 同一台 Mac 上桌面侧栏把 `failed`、`limited`、`woke` 算进 Needs you，Android 只算 `input`，两者计数对不上。
- `approval` 只是桌面端对 `input` 的再分类，Android/iOS 看不到区别；Bot 的工单 `Need`、审批卡（自动化篇新增）、失败的自动化运行都不在任何 Needs you 集合里。
- 「完成未读」在 `has_unseen_activity` 里是未读，在通知里发 `Done`，在侧栏里不属于 NEEDS_YOU——三处对「它算不算要理」没有统一回答。
- 每个端各自是判定源，加一个新需要人类处理的来源（审批卡、Webhook 失败、CI 失败）就要改 5 处。

## 定义

**Needs you = 卡在人类这里、不处理就不会前进的事。** 其余一律不算：

| 分类 | 算 Needs you？ | 理由 |
| --- | --- | --- |
| 会话等你回答（选择题/自由输入/计划确认） | 是，`Input` | 轮次停住 |
| 权限/动作审批（含自动化篇的审批卡 `ApprovalRequest`） | 是，`Approval` | 动作被阻塞 |
| 会话或工具报错需要人处理（`Errored`，含 CI 失败回灌为错误） | 是，`Failed` | 需要决定重试/修改 |
| 用量/额度受限（现在桌面状态串里的 `limited`） | 是，`Limited` | 卡住直到用户处理账户或限额 |
| 休眠唤醒后需要确认（`ChatSleep::state == Woke`） | 是，`Woke` | 需要看一眼 |
| 定时唤醒到点的会话（`ChatSleep::state == Awake` 且有新活动） | 否（归「进行中」或「未读」） | 引擎自己在跑，不需要人 |
| 工单 `Need`（`Input`/`Approval`/`Review`/`Unblock`/`External`） | 是 | 工单停住等负责人 |
| 自动化运行 `Failed` / `TimedOut`（超过渠道重试后） | 是，`AutomationFailed` | 无人处理就永远失败 |
| Webhook 连续被拒/验签失败（同一端点 5 次以上） | 是，`WebhookBroken` | 外部事件已经进不来 |
| 预算耗尽导致派单被拒（自动化篇日预算） | 是，`BudgetExhausted` | 需要人决定加预算或调整 |
| 会话已完成、未读（`Completed` + 未读） | **否** | 没有阻塞；用未读点、Done 通知、已完成分组表达 |
| 会话正在跑（`Working`）、等待后台（`Waiting`）、子代理/后台任务运行中 | 否 | 引擎在推进 |
| 渠道 outbox 重试中 / 已送达 | 否 | 系统在重试 |
| 用户已入睡（`Asleep`）的会话 | 否 | 用户主动延后；到点 `Woke` 才有活动 |
| 已完成且已读 / 已归档 / 已取消 | 否 | — |

「完成未读不算 Needs you」是本模型与现状最大的语义差别：未读是**注意力痕迹**，Needs you 是**阻塞**。两者独立存、独立展示；用户可以选择 Dock 角标只数 Needs you（默认），通知仍按现有 Done/Request/Attention 三档。

## 设计：单源推导在 proto，计算在引擎，各端只读

### 1. 类型与纯函数放 proto（所有端共享）

新模块 `crates/proto/src/attention.rs`：

```rust
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AttentionKind {
    Input,
    Approval,
    Failed,
    Limited,
    Woke,
    TicketNeed,          // 细分见 need_kind
    AutomationFailed,
    WebhookBroken,
    BudgetExhausted,
    #[serde(other)]
    Unknown,
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AttentionItem {
    pub id: String,          // 稳定键：见下；端上用 id 做增删差量
    pub kind: AttentionKind,
    pub source: AttentionSource, // Chat { chat_id, device_id } | Ticket { ticket_id, bot_id, device_id }
                                 // | AutomationRun { run_id, automation_id, device_id } | Webhook { endpoint_id, device_id }
    pub title: String,       // 会话标题 / 工单「tk-12 标题」/ 自动化名 / 端点名
    pub subtitle: Option<String>, // 一句话：在等什么（问题首行、待批动作、错误摘要、Need.note）
    pub need_kind: Option<NeedKind>, // 仅 TicketNeed
    pub priority: u8,        // 越小越靠前：Approval 0，Input/TicketNeed 1，Failed/AutomationFailed/WebhookBroken 2，Limited/BudgetExhausted 3，Woke 4
    pub since: i64,          // 进入 Needs you 的时间（用于排序与去重）
    pub updated_at: i64,
    pub device_id: String,   // 源自哪台设备
}

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct AttentionSummary {
    pub total: u32,
    pub by_kind: BTreeMap<String, u32>, // 键是 AttentionKind 的线格式字符串，未知类归 "unknown"
    pub top: Vec<AttentionItem>,        // 按 (priority, since) 排，默认最多 20 条
    pub revision: u64,                  // 单调递增，端上比大小丢弃旧包
    pub computed_at: i64,
}
```

纯函数 `derive_chat_indicator` 等现有逻辑不动（它们仍决定单会话显示什么），新增：

```rust
pub struct ChatAttentionInput<'a> {
    pub chat: &'a Chat,
    pub indicator: ChatIndicator,
    pub limited: bool,                 // 限流/额度受限信号（现在由桌面宿主映射成 "limited"）
    pub sleep_state: Option<SleepState>, // ChatSleep::state: Awake / Asleep / Woke
    pub ask: Option<&'a AskSummary>,   // 现有 ask_kind: approval | question，下沉为 proto 纯函数
    pub pending_approvals: u32,        // 该会话里 Pending 的 ApprovalRequest 数
}
pub fn chat_attention(input: &ChatAttentionInput) -> Option<AttentionItem>;
pub fn ticket_attention(t: &TicketSummary, device_id: &str) -> Option<AttentionItem>;
pub fn run_attention(r: &AutomationRun, automation_name: &str, device_id: &str) -> Option<AttentionItem>;
```

规则（顺序即优先级，先命中先返回）：

1. `pending_approvals > 0` → `Approval`（即使指标还停在 `AwaitingInput`，避免同一件事被算成 `Input` 一条加 `Approval` 一条）。
2. `indicator == AwaitingInput`：`ask == approval` → `Approval`；否则 `Input`。
3. `indicator == Errored` → `Failed`；`limited` → `Limited`（`Limited` 与 `Woke` 不是 `ChatIndicator` 的变体：前者来自会话的限额信号，后者来自 `ChatSleep::state == Woke`）；`sleep_state == Woke` → `Woke`。
4. `Completed` / `Working` / `Waiting` / `Idle` → `None`。
5. 会话属于 Bot 首页（`bot_id.is_some()`）且由工单驱动 → 不重复计入（由工单的 `Need` 表达），只保留主会话自身的 `Input`/`Approval`。
6. 自动化运行生成的会话（`origin_kind` 为 `automation`/`heartbeat`）：若其运行已 `Succeeded` 或 `Quiet`，会话的 `Completed` 未读不计；若运行 `Failed`/`TimedOut`，只出运行级 `AutomationFailed` 一条，不再重复算会话的 `Failed`。
7. `sleep_state == Asleep` → `None`；`Awake` 不直接产生条目，按 1–3 条判断其指标。
8. 归档会话不参与。

条目 `id` 规则：`chat:<chat_id>`、`ticket:<ticket_id>`、`run:<run_id>`、`webhook:<endpoint_id>`、`budget:<bot_id>:<day>`——同一对象只有一个 id，状态变化改字段不改 id，端上能按 id 做增删差量，不会闪。

### 2. 引擎是唯一计算者

新模块 `crates/engine/src/attention.rs`：

- **输入**：内存里已有的会话视图（`Chat` + `Session` + seen marks + sleep）、工单/收件箱（`bots.sqlite3` 的 `tickets` 与 `approval_requests`）、自动化运行与 Webhook 状态（`automations.sqlite3`）、`AskSummary`（现有 `apps/zgx/src/chat.rs` 的 `ask_kind` 判定下沉到 `crates/proto` 或引擎，桌面宿主不再自己算）。
- **节奏**：订阅各来源的变更通知（现有 watch 通道的广播），合并抖动 150ms 后重算；另有 1 秒周期兜底（`SESSION_STALE_MS` 45 秒过期判定会随时间变化，不能只靠事件）。重算只做 O(会话数 + 未关闭工单 + 近 1 小时运行) 的增量，不做全表扫。
- **输出**：`AttentionSummary` 挂在新的长连接 RPC 上（见下），并且**每台引擎只算自己设备上的来源**；`device_id` 写进每条 item。
- 跨设备联合：移动端与桌面端本来就通过各自设备连接看多个引擎（`list_devices`、设备转发）。客户端订阅每个在线设备的 `WATCH_ATTENTION`，按 `item.id`（已含对象 id，天然全局唯一）取并集、按 `(priority, since)` 排序、总数相加；离线设备显示其最后一次已知摘要并标「离线，X 分钟前」。**不引入中心聚合、不写新表**——Needs you 完全派生自各设备已有的账本与状态，天然不会漂移。
- 桌面单机多窗口：宿主进程订阅本机引擎的 `WATCH_ATTENTION`，把 `total` 作为菜单栏/Dock 角标（macOS `NSApp.setDockTile` / badge label，Windows/Linux 托盘数字），并喂给 Luau 的 `activity.luau`。

### 3. 各端只读，不再自己判定

| 端 | 改法 |
| --- | --- |
| 桌面宿主（Rust） | `apps/zgx/src/sessions.rs` 不再拼 `working/input/failed/done` 决定 Needs you；新增 `attention` 状态订阅 `WATCH_ATTENTION`，把 `AttentionSummary` 注入 Luau。`apps/zgx/src/chat.rs` 的 `is_approval`/`ask_kind` 迁到 proto 纯函数供引擎与桌面共用（过渡期两边都调同一个函数，不再各写一份） |
| 桌面界面（Luau） | `activity.luau` 的 `NEEDS_YOU` 集合与自算逻辑删除，改为读 `attention.get()`（宿主注入的只读 store）；「需要你」货架直接渲染 `top`，点击按 `source` 跳转（`chat` → 会话；`ticket` → Bot 工单页；`run` → 自动化运行详情；`approval` → 审批卡）。`ds/status.luau` 的 `input`/`approval`/`failed`/`limited`/`woke` 状态字符串保留（单会话行内仍显示），但不再决定货架归属 |
| 桌面通知 | `desktop_notify.rs` 的 `ping_since` 改为消费 attention 差量：只对**新进入**的 `Approval`、`Input`、`TicketNeed`、`Failed`/`AutomationFailed` 发 `Request`/`Attention`；`Done` 仍由现有 `last_completed_turn` 发但**不进** Needs you；同一 `item.id` 在 `since` 未变前不重复通知（`since` 变=用户处理过又被重新阻塞，可再通知）；`Approval` 用 `Request` 档并带动作类别 |
| 移动端（`crates/mobile` + Swift/Kotlin） | 新增 UniFFI 暴露的 `AttentionSummary` 与 `attentionChanged` 回调；Android `SessionsScreen.kt` 的「Needs you」筛选和 `crates/mobile/src/layout/rows.rs` 的标签改读 `AttentionSummary`（不再只数 `AWAITING_INPUT`），行内仍可显示单会话 indicator；iOS 同步。语音 `crates/mobile/src/orb.rs` 的 `VoiceOrb::AwaitingInput` 保持不变（那是会话内语音状态，不是全局 Needs you） |
| 渠道（飞书） | Bot 的 `Need` 已经会推送卡片；审批卡新增在渠道里也出「允许/拒绝」按钮，决定后回灌；计数由同一 `AttentionSummary` 给出（Bot 卡片脚注可带「当前还有 N 项需要你」） |
| 推送（APNs/FCM） | 目前 relay 与移动端都没有远程推送；本期**不做**，移动端依赖现有本地通知 + 前台连接。接口上 `AttentionItem` 的 `kind`/`priority` 已足够作为将来推送决策的输入，relay 侧加推送时直接复用 |

### 4. RPC、能力与协议

- `crates/rpc/src/lib.rs` 新增方法常量：`WATCH_ATTENTION`（长连接，首次推完整 `AttentionSummary`，之后推完整快照——体积小，最多 20 条 top，省略 `items` 差量协议的复杂度）、`GET_ATTENTION`（一次取）。仍走现有 `rpc.rs` 的 watch 管道，跨设备走 `forwardable` 转发（与 `WATCH_CHATS` 同路径）。
- `crates/proto/src/workspace.rs` 能力位 `ATTENTION_V1 = "attention-v1"` 加入 `CURRENT`。
- **旧引擎不声明 `attention-v1` 时**，新桌面/新移动端回退到现有本地推导（就是今天的逻辑，保留为 fallback 模块），并在「需要你」标题旁不显示任何新东西；**新引擎 + 旧客户端**时旧客户端继续用它自己的旧逻辑（只数 `AWAITING_INPUT` 等），新字段它不认识但会被 serde 忽略。
- `Chat` 结构**不加** `needs_you` 字段（避免同一事实两处存储与旧端不一致）；唯一事实是 `AttentionSummary` 的 `top`。单会话行内显示继续用现有 `Indicator`/`display_status`。

### 5. 已读 / 处理的清除语义

| 条目 | 出现 | 消失 |
| --- | --- | --- |
| `Input` | 会话指标变为 `AwaitingInput` 且 `ask != approval` | 用户回答（现有 `respond_to_input`）、中断、或会话转入 Working/Idle |
| `Approval` | 会话有待批 `ApprovalRequest`，或 ask_kind 为 approval | 批准/拒绝/过期（`ApprovalRequest` 状态离开 Pending） |
| `Failed` | 指标 `Errored` | 用户重试/发送新消息使指标离开 Errored，或归档 |
| `Limited` | 指标 `Limited` | 额度恢复或用户换配置后指标变化 |
| `Woke` | 指标 `Woke` | 用户打开会话（标记 seen）或新轮次开始 |
| `TicketNeed` | 工单 `status == Waiting` 且有 `need` | 工单被回答/恢复/关闭（`need` 清空或状态离开 Waiting） |
| `AutomationFailed` | 运行终态 `Failed`/`TimedOut` 且结果未投递成功 | 用户在运行历史里「标记已处理」或重跑成功（运行记录加 `acknowledged_at`，加法字段，不建新表） |
| `WebhookBroken` | 同一端点连续验签/路由失败 ≥5 次 | 一次成功投递，或端点停用/删除 |
| `BudgetExhausted` | 预算计数触顶且当日有被拒记录 | 次日（`day` 变化）或用户提高预算 |

`last_seen_at` 只清未读，不清 `Input`/`Approval`/`TicketNeed`/`Failed`：看一眼不算处理完。`Woke` 例外——它的含义就是「叫醒你看一眼」，打开即清。

## 升级、迁移与对历史的影响

| 项 | 升级时 | 旧端 / 回滚 | 历史数据 |
| --- | --- | --- | --- |
| 持久化 | **不建新表、不改旧表**。Needs you 全量派生。仅 `automations.sqlite3` 的 `runs` 表加可空列 `acknowledged_at`（自动化篇账本，`CREATE TABLE`/补列时一并处理） | 旧引擎忽略该列 | 旧运行记录 `acknowledged_at` 为空 = 未确认，按规则参与 |
| 升级那一刻的即时变化 | 历史上处于 `AwaitingInput`/`Errored`/`Limited`/`Woke` 的未归档会话、仍 `Waiting` 且带 `need` 的工单、未确认的失败自动化，会**立刻**出现在 Needs you 与 Dock 角标 | 回滚后新客户端/引擎回退旧口径，角标数字可能变化，无数据损失 | 不重写任何会话、消息、工单、运行记录；历史已完成且已读的会话永远不计；历史 `Completed` 未读仍只是未读 |
| 计数口径变化 | 用户可感知：桌面侧栏的「需要你」数字会比以前**小**（不再含 `woke`? 仍含；主要是 `Completed` 从未算过、`Woke` 打开即清、Bot 工单与自动化失败新增进来）；Android 的「Needs you」会比以前**大**（含 failed/limited/woke/审批/工单/自动化），与桌面一致 | — | 无历史改写；发布说明与首次打开的新手提示里写清口径 |
| proto | 新类型 `AttentionItem`/`AttentionSummary`/`AttentionKind`；`AttentionKind` 带 `#[serde(other)]`；`AutomationRun` 加 `acknowledged_at`；`ApprovalRequest` 新类型（自动化篇） | 旧客户端忽略未知字段/枚举；旧引擎不发 `WATCH_ATTENTION` | — |
| RPC 与能力 | 新方法与 `attention-v1`；旧引擎 → 新端回退本地推导（保留 fallback 到至少两个版本） | 旧端继续自己的旧逻辑 | — |
| 桌面宿主与 Luau | `activity.luau` 读宿主注入的只读 store；Luau 热重载对旧宿主（无该 store）自动走 fallback 分支 | 只回滚宿主则 Luau 走 fallback；只回滚 Luau 则旧界面不受新 store 影响 | — |
| 通知 | `ping_since` 改为消费 attention 差量；通知偏好文件（`ui-settings.json` 的 `notificationsEnabled` 等）键名不变；新增偏好 `dockBadgeCounts: "needsYou" | "all" | "off"` 默认 `needsYou`（未知值按默认） | 旧引擎读该文件忽略未知键 | 不重发历史通知；升级时不为存量 Needs you 批量弹通知（首次快照只设角标，不弹条） |
| 移动端 | 需发新版（绑定再生成）；旧版 App 连新引擎照旧 | 旧版 App 保留旧行为 | — |
| relay | 不改 | — | — |

**升级迁移的好处**（为什么值得做）：

1. 一处定义、各端同数：桌面侧栏、菜单栏/Dock 角标、Android、iOS、桌面通知、Bot 卡片脚标读同一份 `AttentionSummary`，不再出现「桌面说 3 件、手机说 1 件」。
2. 新增「需要人处理」的来源只改 proto 纯函数与引擎输入，各端零改动——自动化篇的 `Approval`、`AutomationFailed`、`BudgetExhausted`、`WebhookBroken` 四类就是第一批受益者。
3. 「完成未读」和「阻塞」分开后，角标不虚高，通知不混：看一眼就能知道哪件事停住了。
4. 纯派生、无迁移风险：不改写任何历史数据、不新增同步表、回滚即回到旧口径。

## 测试与验收

proto 纯函数（`scripts/dev.sh test nia-proto attention`）：

- `chat_attention` 真值表：每个 `ChatIndicator` × `limited`（0/1）× `sleep_state`（none/Awake/Asleep/Woke）× `ask`（none/question/approval）× `pending_approvals`（0/1）× 是否 Bot 首页 × 是否自动化会话 × 是否归档；重点断言 `Completed` 未读 → `None`，`Asleep` → `None`，有 pending approval 时不重复出 `Input`。
- `ticket_attention`：不同 `NeedKind`、无 need、非 Waiting → None。
- `run_attention`：`Failed`/`TimedOut` 且未确认 → 一条；`Succeeded`/`Quiet`/已确认 → None；自动化会话不重复出 `Failed`。
- `AttentionKind` 未知字符串反序列化为 `Unknown`；`by_kind` 计数与 `top` 一致；同对象状态变化 id 不变、`since` 只在进入时更新。

引擎（`scripts/dev.sh bin attention_...`）：

- 会话进入 `AwaitingInput` → `WATCH_ATTENTION` 推一次，`total` 变化；回答后推一次 `total` 归零；重算抖动合并（150ms 内多次变更只推一包）。
- 打开会话（`SET_VIEWPORT_FOCUS` / seen）不清 `Input`；`Woke` 打开即清。
- 工单 `Need` 与审批卡进入/离开摘要；`ApprovalRequest` 批准后 `Approval` 消失且 worker 恢复（与自动化篇用例共用）。
- 通知去重：同一 `item.id` 在 `since` 不变时只发一次 `Request`；升级后的首次快照不发通知只设角标。
- 多设备联合在客户端层测（见下）；引擎侧断言 `device_id` 正确。

桌面与移动：

- `apps/zgx/src` 单测：宿主把 `AttentionSummary` 注入 Luau store、Dock 角标数字取自 `total`、`dockBadgeCounts` 三档、旧引擎无能力位时走 fallback。
- Luau `scripts/dev.sh ui activity_needs_you`（英文 locale + `test_english`）：货架只渲染 `top`，点击 `ticket`/`run`/`approval` 跳转正确，空态文案；`Completed` 未读会话不在 Needs you 而在未读。
- `crates/mobile` 单测：`rows.rs` 标签、Android 筛选计数改用摘要；多设备并集按 `id` 去重、离线设备显示最后已知摘要。

## 分阶段实施

| 阶段 | 内容 | 产出 |
| --- | --- | --- |
| P0 协议与纯函数 | `crates/proto/src/attention.rs` 类型 + 推导函数 + 真值表单测；`ask_kind` 下沉；`AttentionKind` 前向兼容 | 定义落地，各端可引用 |
| P1 引擎与桌面 | `crates/engine/src/attention.rs` 计算与 `WATCH_ATTENTION`/`GET_ATTENTION`、`attention-v1`；桌面宿主订阅 + Dock/菜单栏角标 + 注入 Luau；`activity.luau` 读 store；`ping_since` 接差量 | 桌面一套口径、一个数字（含会话四类 + 工单 `TicketNeed`） |
| P2 移动端与联合 | UniFFI 暴露摘要与回调；Android/iOS 筛选/标签/角标改读摘要；多设备并集与离线显示 | 手机与桌面同数 |
| P3 扩展来源 | 接入自动化篇的 `Approval`、`AutomationFailed`、`WebhookBroken`、`BudgetExhausted` 与「标记已处理」；飞书卡片脚注；Today 面板直接消费 `AttentionSummary` | 所有阻塞来源收口 |

P0–P1 不依赖另外两篇（`TicketNeed` 今天就有数据）；P3 跟自动化篇 P4 一起上。

## 风险与取舍

- **口径变化带来的用户困惑**：升级后数字会变（尤其移动端变大、桌面侧栏结构变）。在发布说明写清三类：阻塞才算、完成未读不算、工单/自动化也进来。`attention_rank` 与单会话状态显示保持原样，用户对单个会话的直觉不变。
- **抖动与重复通知**：`AwaitingInput` ↔ `Working` 交替（模型问一句又继续）可能造成条目闪动。引擎合并 150ms，通知按 `item.id` 去重且 `since` 不变不重发；条目从摘要消失再加回视为新事件（用户没处理就不该反复弹——为防抖，同一 id 10 分钟内再次进入不重复弹，保留角标变化）。
- **`Errored` 的粒度**：没有任何待办的模型报错也进 Needs you，可能偏多；`Failed` 排第二优先级且通知档是 `Attention`，用户可把 `dockBadgeCounts` 设为 `needsYou` 或 `off`，暂不按错误类型细分（等有了真实数据再调）。
- **多设备离线摘要**：离线设备的最后已知摘要可能已过期；显示「离线，X 分钟前」而不是假装准确；不做后台推送（APNs/FCM）是已知缺口，后续用同一 `AttentionItem` 作为推送决策输入。
- **不做的**：不把 Needs you 做成可同步的持久文档（纯派生即可，避免同步冲突）；不在服务端（relay）聚合；不改单会话排序（`sort_active` 仍按最近活动，不按注意力分桶）；不做「全部已读即清空」，阻塞类必须真处理。
