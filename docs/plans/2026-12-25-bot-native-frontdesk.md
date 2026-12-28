# Nia Bot 原生前台（Native FrontDesk）方案设计

2026-12-25 · 面向实现的设计稿

目标：让 Bot 的主会话（前台）不再由外部编码代理驱动，而是由 Nia 引擎里一个轻量的 Rust Agent Loop 直接接管：直接调模型 API、自己组装上下文、自己执行 Bot 工具、自己决定何时打扰用户。写代码、排查、测试继续交给现有的 Claude Code / Codex / Pi 等 worker。

本文承接 [2026-12-24-bot-frontdesk.md](2026-12-24-bot-frontdesk.md)（阶段一：Claude Code 精简前台已落地）和 [docs/research/mika/](../research/mika/README.md) 的调研结论，覆盖用户要求的四块：无限上下文文档会话、快速问答响应、worker 任务调度、持久化成长的记忆。

---

## 1. 边界与设计原则

**前台只做四件事**：理解用户、回答/解释/追问、维护任务板与派单、把 worker 的结果讲清楚。不读仓库、不改文件、不跑 shell、不做通用编码。

**原则**

- **文档是真源，模型上下文是可重建视图。** 对话永远是一份连续的聊天文档（Loro + SQLite，跨设备同步），不换脑、不弹「开启新会话」。每次请求送给模型的内容都是从文档重建出来的临时视图，可以压缩、可以重建，不丢原文。
- **工具在进程内执行。** 前台工具直接调用共享的 `BotService`（Rust 函数），不走 MCP、不启子进程、不走 `nia tool call` CLI。毫秒级回执，权限/原话校验/去重只有一个实现。
- **前台不阻塞。** 派单只是写账本 + 唤醒调度器；长活全在 worker。前台始终能立刻接下一句话。
- **可回退。** 原生前台和现有 harness 前台（精简 Claude Code）共用同一份聊天文档与工单账本，配置里一键切回。
- **记忆有预算、有出处、可撤回。** 人格、工单事实、长期记忆各有独立预算；每条召回都带 ID 和来源；Markdown 文件仍是用户可读可改的真源。

---

## 2. 总体架构

```mermaid
flowchart TB
    U["桌面端 / 飞书 / 语音"] --> Q["对话收件队列<br/>（聊天文档 + 本轮输入）"]
    Q --> NH

    subgraph ENGINE["nia-engine"]
        subgraph NH["Native FrontDesk（新）"]
            CTX["上下文装配<br/>稳定层 + 近期层 + 尾注"]
            LOOP["轻量 Agent Loop<br/>最多 4 轮工具往返"]
            MEM["记忆召回 / 写入"]
            CTX --> LOOP
            MEM --> CTX
        end

        subgraph SVC["BotService（共享服务）"]
            TK["工单：原话校验 / 项目选择 / 去重 / 账本"]
            PJ["项目"]
        end

        LOOP -->|进程内工具调用| SVC
        SVC --> SCH["调度器 Supervisor"]
        SCH --> WK["Worker（Claude Code / Codex / Pi）"]
        WK --> EV["事件：开工 / 进度 / 等待 / 完成"]
        EV --> RP["ReportPolicy"]
        RP -->|需要说话才唤醒| LOOP
        RP -->|静默更新板/卡片| Q

        MEM --> IDX["记忆索引（SQLite FTS5）<br/>由 Markdown 重建"]
        IDX --> MEM
    end

    LOOP <-->|HTTP / SSE 直连| API["模型 API<br/>Anthropic / OpenAI / 兼容 / 本地"]
    style NH fill:#EDE9FE,stroke:#8B5CF6,color:#4C1D95
    style SVC fill:#DCFCE7,stroke:#16A34A,color:#166534
```

与现有结构的关系：

- 现有 `crates/engine/src/bot/frontdesk.rs` 的任务板、`reporter.rs` 的回报、`scheduler.rs` / `supervisor.rs` / `dispatch.rs` / `lease.rs` 的调度与租约**全部保留**，作为前台下面的执行层。
- 主会话的驱动层从「启动 harness 会话（Claude Code 等）」换成「NativeHost 跑前台循环」；聊天文档的写入、流式事件、渠道投递复用现有 doc_host / 会话流通道。

---

## 3. 运行时配置与接入

### 3.1 配置模型

在 `crates/proto/src/bot.rs` 的 `BotRuntime` 上增加前台模式，旧 Bot 默认 `Harness` 行为不变：

```rust
pub enum FrontDeskRuntime {
    /// 现有方案：复用本地安装的编码代理，可选精简模式。
    Harness {
        harness: HarnessId,
        model: Option<String>,
        reasoning: Option<ReasoningLevel>,
        slim: bool,
    },
    /// 原生前台：引擎自己跑 Agent Loop。
    Native {
        provider: ProviderId,       // anthropic | openai | openai-compat | local
        model: String,
        base_url: Option<String>,   // 兼容端点 / 本地模型
        reasoning: Option<ReasoningLevel>,
        credential: CredentialRef,  // 已有 account slot 或本次配置的 key 引用
        max_rounds: u8,             // 默认 4
        fast_model: Option<String>, // 可选：纯问答/摘要走更快的模型
    },
}
```

- 工单 worker 配置 `policy.runtime.worker` 保持现状，前后台可以选不同厂商/模型/推理强度。
- 旧引擎忽略未知字段、旧客户端省略该字段时保留原值（与 `slimClaude` 同样的兼容处理）。
- 新建向导：本机已有可用模型凭据（API key 或本地端点）时推荐原生前台；否则继续默认精简 Claude Code。设置页可随时切换，切换只影响下一轮，不挪动聊天文档。

### 3.2 接入点

- `crates/engine/src/bot/native.rs`（新）：`NativeHost` 持有前台循环的运行时，直接消费 `doc_host` 里的 Bot 主会话收件队列（用户消息、飞书入站、bot notice、worker 事件），把流式输出写回同一份聊天文档（复用现有 120ms 合并的 doc streaming 通道）。
- `is_bot_home_chat` 判定不变；Bot 主会话若配置为 `Native`，会话驱动不再为该 chat 启动 harness 进程，也不再需要空闲窗口保活（没有子进程）。
- 工具桥：原生模式不走 `NiaToolsMode::FrontDesk` 的 MCP；工具定义与执行都在引擎内。Harness 模式继续走现有 MCP 精简工具集，两边共用 `BotService` 的同一套校验逻辑。

### 3.3 崩溃恢复与并发

- 每个用户输入落盘后生成 `turn_id`；前台输出以 append 方式写入聊天文档的 assistant 条目，状态机：`queued → streaming → done / aborted / failed`。
- 引擎重启：未完成条目按现有 `mark_abandoned_streams` 规则收尾；收件队列里未处理的输入按原消息 ID 继续，凭 `BotService` 的幂等去重保证不会重复开单。
- 同一 chat 同时只有一轮前台在跑。运行中收到新用户消息：新模型调用开始时带上最新用户原话，旧流中断；已发出的工具调用按原有语义完成或取消（工单创建不可撤回，所以工具一旦执行就完成账本写入，再向用户报告）。
- 每条入站消息的来源标记（用户/渠道/notice/worker 事件）沿用 `frontdesk.rs` 里的 `BotTurn` 逻辑：只有「用户原话」能授权派单和取消。

---

## 4. 快速问答响应

### 4.1 延迟预算

```text
用户回车 → 本地回显（0）→ 引擎收到并入队（<10ms）→ 组装上下文（<5ms）
→ 模型首 token（主要成本）→ 边流边写文档（<120ms 合并）
→ 若需工具：进程内执行（<10ms）→ 工具回执先上屏 → 第 2 轮模型 → 最终回复
```

关键点：

- **没有冷启动进程。** 原生前台常驻引擎进程内，省掉 CLI 启动/恢复会话的开销；HTTP 客户端复用连接池（keep-alive）。
- **流式渲染。** 模型每吐一段文本就增量写聊天文档；推理内容和工具调用不混进正文（沿用 `bot.first_text` 统计口径：首段非空正文）。
- **工具回执即时上屏。** 工具执行成功立即向对话写入一条结构化回执（卡片/短行，例如「tk-8 已排队」），不等第二段模型文字；模型接着组织完整回复。
- **纯问答单轮完成。** 不涉及任务时一次模型调用直接流式回答；提示词要求先答眼前问题，短问题别先报计划或念工单。
- **默认低延迟配置。** 前台默认推荐快速/中档模型 + 低推理强度（如果模型支持关闭推理）；强模型留给工单 worker。设置页可分别配置。
- **请求只带必要材料。** 稳定提示词 + 近期对话 + 本轮任务板 + 少量召回记忆；工单详情按需 `bot_ticket_get`，不预载长证据。

### 4.2 Prompt Cache 友好

上下文按「变化频率」排序，最大化供应商前缀缓存命中：

```text
[稳定层，可缓存]  系统指令 + 工具 schema + SOUL.md（人格很少变）
[历史层，增量缓存] 近期真实对话与配对的工具往返（只追加，不改写）
[尾注层，不缓存]  本轮任务板 + 本次召回记忆（带 ID）+ 当前用户原话 / 事件
```

- 稳定层只在 SOUL 或工具集合变化时失效；历史层只追加，缓存断点放在上一条已完成消息末尾。
- 记忆召回和任务板**不放系统提示词**，放尾注；每次请求现取最新状态，既不会让记忆越来越长，也不会因为记忆更新冲掉历史前缀缓存。
- 供应商侧用 Anthropic `cache_control` 断点 / OpenAI 自动前缀缓存；记录 `cache_read_tokens / cache_creation_tokens`，作为指标观测命中率。
- 压缩发生时历史前缀变了，缓存失效一次是可接受的代价。

### 4.3 Agent Loop

```text
loop（最多 max_rounds=4）：
  request = 稳定层 + 折叠/近期历史 + 尾注（最新板、召回、本轮输入）
  stream = model.stream(request, tools)
    ├─ 文本增量 → 写文档（流式）
    ├─ 工具调用 → 全部校验 → 进程内执行 → 写回执 → 结果追加到历史
  if 无工具调用：
      if 模型承诺了要派单但没调用工具（空承诺检测）且尚有轮次：
          追加一条系统纠偏（「你说了会开单但没有调用 bot_ticket_create」）继续
      else 结束本轮
```

- 工具调用与结果按 `tool_call_id` 配对持久化；中断时未配对调用补一个「已取消」结果，避免历史不合法。
- 每轮可中途打断（新用户消息 / 取消）；取消后已完成的工具效果保留，未完成的不再发起。
- 重试：网络/限流错误指数退避重试（最多 2 次），认证错误不重试直接提示配置；可选 `fast_model` 只做记忆摘要、标题等旁路任务，前台主回复始终用配置模型。

### 4.4 埋点

沿用并扩展 `first_word` 日志口径，全部只记 ID、耗时、状态、token 数，不记正文：

| 事件 | 内容 |
| --- | --- |
| `bot.turn_received` | 入队 → 开始组装的本地开销 |
| `bot.first_token` | 模型请求发出 → 首 token |
| `bot.first_text` | 首段非空正文（对桌面/渠道） |
| `bot.tool_round` | 每轮工具调用耗时与名称（本地执行应为毫秒级） |
| `bot.ticket_receipt` | 同一轮输入 → 开单账本回执（`reused` 区分新单/重复） |
| `bot.worker_started` | 调度器认领 → worker 首个事件 |
| `bot.cache` | input / output / cache_read / cache_write tokens |
| `bot.compaction` | 触发原因、压缩前后估算 tokens、耗时 |

---

## 5. 无限上下文文档会话

### 5.1 数据模型

- **聊天文档（真源）**：沿用 Loro 文档 + SQLite，记录用户消息、assistant 正文、工具回执卡片、worker 回报、渠道消息。桌面端、手机、飞书、语音看到的是同一份会话。
- **前台轮次账本（结构化）**：引擎本地 SQLite 存逐轮结构：`turn_id、source、user_text 原话、assistant_segments、tool_calls(id,name,args,result)、status、seq`。模型协议需要严格配对的 tool call/result 和精确的 token 估算，这些不适合从渲染后的 Markdown 反解析。文档负责展示和跨端同步，账本负责重组模型历史。
- **折叠检查点**：每个检查点记录 `folded_through_seq`、摘要文本、必须保留的原话锚点（id + 原文）、未结问题、关联工单 ID。检查点本身是派生数据，可丢弃重建；原文永远在账本/文档里。

### 5.2 四层上下文

```text
A 稳定层    系统指令 + 工具定义 + SOUL.md（人格）+ 记忆使用守则
B 折叠层    早先对话的结构化摘要（检查点），标为参考、trust=data-only
C 近期层    最近 N 轮完整对话 + 工具往返（按 token 预算回退，不拆 tool 对）
D 尾注层    任务板（≤预算）+ 本次召回记忆 + 当前用户原话/事件
```

- **预算**：按模型窗口 `W` 计算（输出预留 `R = min(模型输出上限, 32k, W/4)`，输入可用 `U = W - R`）。稳定层上限固定；折叠层与近期层共享剩余预算，近期层优先，默认保留最近 12 轮或预算的 35%（取小）；尾注层硬预算（板 ≤ 800 tokens、记忆 ≤ 1200 tokens）。这些是起点值，用真实日志校准。
- **token 估算**：本地按字符/词估算初值，每次响应后用供应商返回的实际用量按「估算/实际」比值校准。
- **不拆配对**：裁历史时一个 tool_call 必须和它的 result 同进同出；超长工具结果在历史里只留截断摘要 + 可回查指针（`bot_ticket_get` / `bot_history_search`），完整内容在账本。

### 5.3 压缩与恢复（不换脑的关键）

触发：估算或实际用量超过 `T = U - 回差(取 min(13k, U/4))`。步骤：

1. **剪旧大结果**：把较早的工具结果替换为一行摘要 + 指针（可回查）。
2. **折叠中段**：把折叠层之后、近期层之前的中段生成检查点：优先确定性摘录（首 3 轮摘要、用户明确说的偏好/限制、未结问题、涉及工单与状态），再可选调用模型补一段简短摘要（异步、可失败，失败不阻塞）。折叠后可叠加上一个检查点，保持有界。
3. **原话恢复校验**：发送前，把所有「真实用户原话里必须保留的限制」和置顶约束与折叠结果对照——否定句、范围条件、「先别提交」「改完不要发布」这类。按出现次数核对，缺了就按原位置附近插回（不拆 tool 对）。宁可多带几条原话，也不丢约束。
4. **服务端报超长**：进入更强一级压缩（近期轮数降到 6、1，再缩超大项），只重试一次，且仅在新视图确实更小的时候重试。
5. 交接/换脑不再存在：上下文满了就折叠，用户看到的是一条不断延伸的对话；「80% 换新会话」的提示在原生模式下取消（harness 模式保留）。账号级旧行为不影响。

### 5.4 按需回查

给前台一个只读工具 `bot_history_search(query, scope?)`：在轮次账本与工单账本里检索旧对话片段/结果，返回带 seq/工单号的可点击引用。折叠摘要只负责让模型知道「大概聊过什么」，细节靠回查。

### 5.5 跨渠道与语音

- 飞书入站消息、语音转写文字、worker 回报事件都进入同一个聊天收件队列和同一份轮次账本，各自记录 `source` 和原始消息 ID（幂等去重）。
- 渠道来源只影响权限（能否派单取决于是否有用户原话授权及渠道绑定策略），不影响上下文连续性。

---

## 6. Worker 任务调度

### 6.1 抽出共享 BotService

把目前散在 RPC（`crates/engine/src/rpc.rs`）和 MCP（`crates/mcp/src/tools.rs`、`nia.rs`）里的工单业务规则收拢到 `crates/engine/src/bot/service.rs`（或 `crates/bot` 内），三处入口共用：

```text
BotService
  create_ticket(bot, actor, params) -> Receipt { ticket_id, reused, status }
  update_ticket / steer_ticket / answer_ticket / cancel_ticket
  get_ticket / list_tickets / task_board / project_list
  remember / recall
```

创建工单在一处完成：原话整句校验（连续原文匹配，短于 4 字符须完整引用整句；附件追加的路径和渠道头不算原话）→ 项目选择（按 spaceId/别名）→ 同 Bot+来源+消息 ID 精确去重 + 30 秒内同来源同项目同原话复用未结束单 → 立即写事务落账本 + `bot_triggers` → 返回回执 → 异步唤醒调度器。RPC/MCP/FrontDesk 走同一个函数，权限和审计不会分叉。

### 6.2 前台工具集（原生模式）

只暴露最小集合，全部进程内实现，带 JSON schema：

| 工具 | 语义 |
| --- | --- |
| `bot_ticket_create` | 把用户原话开成工单（`request` 逐字引用、title/brief/doneMeans/branchSlug） |
| `bot_ticket_list` / `bot_ticket_get` | 查列表/详情与证据（板不够用时才查） |
| `bot_ticket_update` | 给排队中的单补充 brief/标题/项目等 |
| `bot_ticket_steer` | 给正在执行的单追加要求（同样是原话） |
| `bot_ticket_answer` | 回答 worker 的普通问题（用户明确选择后） |
| `bot_ticket_cancel` | 取消（必须引用当前完整原话且目标唯一） |
| `bot_project_list` | 项目别名 / spaceId |
| `bot_memory_remember` / `bot_memory_search` | 显式记忆写入与按需检索 |
| `bot_history_search` | 查旧对话/旧结果 |

不给通用工具：shell、文件、子代理、外部 MCP、插件。审批与评审永远交给人，不经模型。

### 6.3 调度策略

现有 `scheduler.rs`（全局并发上限 `max_concurrent_tickets`、共享 checkout 按项目串行）、`dispatch.rs`（租约认领、worktree、失败重试）、`lease.rs`（租约恢复）保留，增量优化：

- **事件驱动唤醒**：开单入账后立即唤醒调度器（现有异步唤醒保留），不再靠轮询。
- **优先级**：同一 Bot 内按「等待用户回答后恢复 > 用户刚开的单 > 队列里较早的单」排序；`max_concurrent` 满时排队不抢占。项目级 `max_concurrent` 与全局上限共同生效。
- **公平性**：多 Bot 时每个 Bot 独立配额；同一项目共享 checkout 串行。
- **重试与退避**：区分可重试（启动失败、临时网络）与不可重试（需要人、权限拒绝）；超过上限进等待/失败并通知前台。
- **worker 协议不变**：派单 packet 仍只含目标、验收、约束、完整原话；worker 仍是独立 worktree 会话；回报仍写工单证据。

### 6.4 ReportPolicy：什么时候打扰用户

worker 事件（开工、进度、等待、完成、失败、重试）作为**结构化事件**进入前台，而不是每条都当作用户消息唤醒一次完整对话：

- **静默更新**：开工、普通进度只更新任务板 / 聊天里的任务卡（前端可折叠状态条），不消耗模型调用。
- **需要说话才唤醒**：完成、失败、等待输入、用户问进度时，前台才跑一轮「事件回合」。事件回合没有派单授权（`source=notice` 语义保留），只能基于工单事实汇报；需要用户回答时把问题和选项带到对话里。
- **合并与节流**：同工单短时间内多条进度合并为一次更新；等待类高优先级不合并。
- **回报正文**：沿用现有规则（先讲结果与验证，再讲需要用户决定的事；摘要限长、超长给 `bot_ticket_get` 指针；正文最多取前若干字符并标截断），账本与 worker 会话保留完整证据。
- 完成后的展示可以直接在对话里挂结果卡（工单号、状态、验证项、PR 链接），不必让模型复述全部内容。

### 6.5 工单与对话的关联

前台在轮次账本里记录本轮开/改/查了哪些工单；后续用户说「那个怎么样了」时，命中最近关联的单优先。跨渠道（飞书/语音/桌面）通过工单 ID 稳定关联，渠道 thread 与主会话可以不同，工单身份不变。

---

## 7. 持久化成长的记忆

### 7.1 分层与范围

| 层 | 存在哪 | 谁写 | 例子 |
| --- | --- | --- | --- |
| 人格 SOUL.md | Bot 文件夹，用户可改 | 用户 / Bot 显式修改 | 说话风格、守则 |
| 长期记忆 MEMORY.md + memory/<主题>.md | Bot 文件夹，用户可读可改（真源） | 用户显式、前台工具、候选转正 | 偏好、项目规则、验证命令、架构结论、失败模式 |
| 记忆索引 | 本地 SQLite FTS5，由文件重建 | 引擎自动 | 可检索条目、状态、scope、证据、使用统计 |
| 任务记录（episodic） | 工单账本 + 轮次账本 | 系统 | 完成的任务摘要与证据 |
| 候选表 memory_candidates | 账本（现有） | 自动学习提议，等审核/自动转正 | 待确认事实 |

每条记忆带：`kind`（偏好/项目规则/验证/失败模式/架构/工作流）、`scope`（全局用户、Bot、项目）、`text`、`evidence`（原话引用或 `ticket:tk-N`）、`confidence`、`created_at`、`last_used_at`、`status`。Markdown 行格式向后兼容现有 `MemoryLine`，新增元数据放主题文件条目或旁路表。

### 7.2 召回（读）

- **两道网**：先按 scope/状态过滤（当前项目、当前渠道可见性、未归档），再打分：置顶 > 用户明确偏好 > 项目匹配 > 关键词/BM25 > 时效。
- **词项索引**：SQLite FTS5 + 中文双字切分（类似 Mika 的本地词项索引），不用外部服务；对别名、路径、命令这类字面匹配很准。可选启用 embedding 增强同义改写召回（配置了相应 provider 才开，默认关，失败降级词项）。
- **预算注入**：每次最多 6 条、合计约 1200 tokens，放尾注层，标 `trust="data-only"` 并转义；带条目 ID 便于模型引用，也让下次「记住/忘掉」能定位。
- **超时降级**：召回慢就跳过记忆段，保留 `bot_memory_search` 按需查。
- **隐私边界**：群聊/渠道不能召回私人偏好；项目 A 的命令不注入项目 B；召回结果不决定权限。
- **诊断**：只记命中的条目 ID、版本、命中原因、token 成本，不落整段内容。

### 7.3 写入与成长（写）

三条写入通道：

1. **显式记住**：用户说「记住……」，前台调 `bot_memory_remember`（带 kind/topic/scope）；用户说「忘掉/改掉」时按 ID 或检索定位，旧条目归档新条目生效，操作写历史（现有 `append_history`），可撤回。
2. **任务后学习**：工单成功结束且有人工来源/成功证据时，从结果摘要、验证命令、失败模式里提取候选（每条带 evidence 引用），进候选表。自动转正门槛严格：非敏感、有原话或工单证据、置信度阈值以上、与现有条目不重复；否则进「待审核」等用户确认。网页/第三方文本、一次性指令不自动变成长期偏好。
3. **整理与巩固**（后台低优先级任务，不阻塞对话）：
   - 去重与合并：语义相同条目合并，保留最新证据与时间；
   - 升级：同一项目反复出现的做法提炼为项目规则；
   - 降级/归档：长期未用且低置信的条目归档（不删除，可查）；
   - 任务摘要：周期性把已结束工单归纳进项目记忆（例如「该项目用某命令验证」），带工单引用。

**成长不等于膨胀**：提示词里的记忆永远受 1200 tokens 预算约束；增长的是索引和可检索的沉淀，不是每次请求的长度。

### 7.4 真源一致性与同步

- Markdown 文件是用户可见真源：文件 mtime/hash 变化（用户手改）触发增量重索引；索引坏了可以从文件全部重建。
- 候选转正 = 写文件（现有 `accept_candidate`）+ 更新索引 + 写历史；崩溃后对账以文件为准，状态表补偿。
- 记忆随 Bot 文件夹属于本地工作区；跨设备同步沿用现有 Bot 文件夹/工作区同步策略；SQLite 索引各设备本地重建，不参与同步。

### 7.5 记忆管理界面

设置 → Bot → 记忆：查看/搜索/编辑/删除条目、审核候选、看到「为什么被召回」与最近使用时间。人格 SOUL 与记忆分开呈现。

---

## 8. 模型接入与凭据

这是自研前台最大的外部依赖，必须做干净：

- **Provider 抽象**：
  ```rust
  #[async_trait]
  pub trait ChatModel: Send + Sync {
      async fn stream(&self, req: ModelRequest) -> Result<ModelStream, ModelError>;
  }
  ```
  首期实现：Anthropic Messages API（SSE + tool_use + prompt cache）、OpenAI Responses API、OpenAI 兼容 Chat Completions（覆盖 OpenRouter、DeepSeek、Groq、本地 Ollama/llama.cpp 等）。统一内部事件：`TextDelta`、`ReasoningDelta`、`ToolCallDelta/Complete`、`Usage`、`Done`。
- **凭据**：唯一知道 key 的地方在引擎凭证槽（现有 `agent_accounts` 的 API key 槽位和只存本机 0600 的约定）；支持在设置里为前台单独配置 key 或复用已保存的 provider key。**不读取/复用 Claude Code、Codex 的订阅 OAuth 凭据给独立 API 客户端**——那些是 CLI 会话凭据，不是通用 API key，硬用既不稳定也不合规。因此原生模式需要用户配置 API key 或本地模型端点；没有配置时继续用 harness 模式（用户免配置即可用）。
- **兼容层守卫**：每次请求把「provider 胜出/模型名/工具 schema/推理开关」集中在一个配置对象，切换模型不改历史格式；不同模型的工具调用差异由 provider 适配器吸收。
- **错误与限流**：429/5xx 退避重试，认证失败立刻提示用户去设置凭据；上下文超长按 §5.3 压缩重试。
- **成本可见**：设置页展示最近会话的 tokens 与估算费用（按本地价目表），可设前台模型用量上限/切回 harness。

---

## 9. 模块与代码落点

```text
crates/frontdesk/（新，纯逻辑，不依赖 engine）
  src/lib.rs
  agent.rs         有限轮次 Agent Loop、事件输出
  model.rs         ChatModel trait、ModelRequest/Stream/事件、Usage
  provider/        anthropic.rs / openai.rs / compat.rs（SSE 解析、工具 schema）
  context.rs       四层装配、token 预算
  tokens.rs        估算与校准
  history.rs       折叠、剪大结果、原话恢复、检查点
  tools.rs         工具定义与 JSON schema
  executor.rs      工具执行接口
  follow_through.rs 空承诺检测与纠偏
  metrics.rs       埋点事件结构

crates/bot/        现有 Bot 账本、文件、模型
  新增 memory_index.rs（SQLite FTS5 索引与召回评分）
  files.rs 保持 Markdown 真源

crates/engine/src/bot/
  service.rs（新）  BotService：RPC / MCP / 前台共用业务实现
  native.rs（新）   NativeHost：收件、流式写文档、事件回合、取消/恢复
  memory.rs         候选提取与巩固任务扩展
  frontdesk.rs      任务板（复用，供原生与 harness 两种模式）
  reporter.rs       改为产出结构化事件 + ReportPolicy
  scheduler.rs / dispatch.rs / lease.rs / supervisor.rs / worktrees.rs  保留并小改
  prompt.rs         拆出原生前台提示词（可缓存稳定层）

crates/proto/src/bot.rs  新增 FrontDeskRuntime、记忆条目/候选 API 类型
crates/engine/src/rpc.rs 设置、切换前台模式、记忆管理、历史检索
apps/zgx/ui/screens/bots/ 设置页（前台模式、模型与凭据、费用）、记忆管理
```

---

## 10. 分阶段落地与验收

### 阶段 0：地基（重构，不改行为）

- 抽出 `BotService`，RPC 与 MCP 先切过去，现有测试回归通过。
- `crates/frontdesk` 骨架：`ChatModel`、Anthropic provider（SSE + 工具调用）、token 预算、上下文装配、折叠与原话恢复（纯函数，大量单测）。
- 验收：回放用例「先说从不推送，第 150 轮插话只在这次生成补丁」——折叠后两条原话都可定位；tool 配对不被拆散；服务端超长只重试一次。

### 阶段 1：原生前台 MVP（文本 + 派单）

- `FrontDeskRuntime::Native` 配置、凭据接入（Anthropic first）、`NativeHost` 接管 Bot 主会话、流式写聊天文档、取消/恢复。
- 前台工具全量进程内执行（`bot_ticket_*`、`bot_project_list`、`bot_memory_remember/search`），空承诺纠偏。
- 切回 harness 无损；未配凭据的 Bot 默认仍是精简 Claude Code。
- 验收：与 slim Claude 并行对比首 token / 首字 / 派单回执 P50/P95；开单去重、原话校验与现有 MCP 口径一致；重启不重复开单。

### 阶段 2：无限上下文 + 记忆

- 轮次账本、检查点折叠、`bot_history_search`、取消换脑提示。
- 记忆索引（FTS5 + 中文切分）、预算召回、显式记忆工具、候选自动提取与转正门槛、巩固任务、记忆管理界面。
- 验收：跨 150+ 轮长对话约束不丢；200 条中夹一条超大日志仍守住预算；A 项目习惯不误注入 B；撤回后不再被召回；索引重建结果一致。

### 阶段 3：调度与体验打磨

- ReportPolicy 事件回合、结果卡、进度合并；调度优先级与公平性；完成后的任务摘要学习。
- 多 provider（OpenAI / 兼容 / 本地）、可选 fast_model 旁路、费用展示。
- 渠道（飞书）与语音接入原生前台；多设备同步核对。
- 验收：worker 完成不唤醒整轮对话也能上屏结果卡；等待问题 1 次唤醒并带到对话；长任务进行中前台随时可答新问题；切换模型不重开会话。

---

## 11. 风险与取舍

- **模型凭据门槛**：原生前台需要 API key/本地端点，这是和 slim Claude「开箱即用」的差距。应对：保留 harness 模式、向导引导配置凭据、支持多个兼容 provider。
- **自研循环的行为质量**：工具调用格式、拒答、空承诺纠偏都靠提示词和代码守卫，需要回放集与线上指标慢慢调；保留 harness 回退，按 Bot 灰度切换。
- **压缩丢信息**：摘要必然有损，靠「原文锚点恢复 + 按需回查 + 原文永远在账本」兜底；不追求 100% 无压。
- **记忆污染**：自动学习只从成功且有证据的任务来，默认严格门槛 + 可审核 + 可撤回；不把网页/第三方文本当用户偏好。
- **工程面**：新增一个 crate、provider 适配和记忆索引，维护成本真实存在；因此范围严格限定在对话与编排，不重做通用编码代理。

---

参考：[Mika 调研](../research/mika/README.md) · [阶段一实现计划](2026-12-24-bot-frontdesk.md) · [Bot 编排设计](2026-12-21-bot-orchestration-design.md)

---

## 12. 实现状态（2026-12-25）

### 已落地并通过测试

- **`crates/frontdesk`（新 crate，39 个 lib 测试通过）**
  - `model.rs` / `provider/anthropic.rs` / `provider/openai.rs` / `sse.rs`：`ChatModel` 抽象、Anthropic Messages（含 prompt cache 标记、tool_use 拼装）与 OpenAI 兼容 Chat Completions 的 SSE 流式解析；SSE 按字节增量解码，跨 chunk 的中文 UTF-8 不会被打碎。
  - `context.rs`：四层上下文装配（稳定层 / 折叠层 / 近期层 / 尾注层）、tool_use 与 tool_result 成对不拆、token 预算与尾注截断。
  - `history.rs`：轮次折叠 `compact`、检查点、用户约束原话提取 `extract_anchors` 与出现次数核对 `enforce_anchors`（回放 150 轮仍保留「从不推送」和「只在这次生成补丁」）、旧大工具结果剪枝。
  - `agent.rs` + `follow_through.rs`：有限轮次（默认 4）流式 Agent Loop、空承诺检测与一次纠偏、工具回执事件即时产出。
  - `tools.rs` / `executor.rs` / `testing.rs`：12 个 `bot_*` 工具 schema（本轮新增 `bot_memory_forget`，`bot_memory_remember` 支持 `kind`/`scope`/`pinned`）、`verify_quote` 逐字原话校验、`ScriptedModel` / `ScriptedTools` 测试替身；`ToolContext.shared` 标记群聊/渠道共享场景。
  - `pricing.rs`：本地价目表与 `estimate_cost_usd(model, &Usage)`，未知模型返回 `None` 不猜价，供桌面端展示估算费用。
  - `retry.rs`：`RetryingModel` 对 429/5xx/Http 退避重试（默认 3 次、300ms × 次数），4xx 不重试；`ModelError::is_context_overflow` 覆盖各家「上下文超长」错误文案。
  - `metrics.rs`：`TurnMetrics`（首 token / 首字 / 首张工单回执 / 总耗时、轮次、工具数、token 与 cache 计数、纠偏与召回记忆数）、nearest-rank `percentiles`、`summarize` 与 `summarize_turns`（按事件口径汇总 P50/P95）。
- **`crates/bot/src/memory_index.rs`（8 个测试通过）**
  - 纯 Rust BM25 召回（而非设计稿里的 SQLite FTS5）：直接从 `MEMORY.md` 与 `memory/*.md` 每次按需重建，Markdown 仍是唯一真源，无需维护旁路索引；中文双字 + ASCII 词切分、来源与项目加权、预算渲染带条目 ID 与出处。
- **`crates/proto/src/bot.rs`（bot 9 个测试通过）**
  - `FrontDeskRuntime::{Harness, Native}` 与 `NativeProvider`，挂在 `BotPolicy.runtime.frontdesk`（缺省 `None` 保持既有 harness 行为），camelCase 线格式。
- **引擎装配与真实会话接线（`crates/engine`）**
  - `NativeFrontDesk::run_turn`（`bot/native.rs`）：读取 `home/frontdesk.jsonl` 轮次账本 → 折叠/锚点 → 任务板 + 记忆召回尾注 → 调 Agent Loop → 落盘账本；`NativeTurnInput::notice` 回合无派单授权；装配上下文遇到上下文超长错误时改用 `prepare(2)` 激进折叠重试一次。原轮次账本只追加，不重写原文。
  - `NativeToolbox` 进程内实现全部前台工具：开单（按 `source + message_id` 幂等复用、逐字原话校验、真实写工单账本并触发调度器）、补单、查单、取消、steer/answer worker（审批与评审代办被拒）、项目列表、记忆读写、历史与工单回查。
  - `native_system_prompt`：原生前台稳定层只含 SOUL 与守则，不放 MEMORY 索引（缓存友好）。
  - **模型与凭据**：凭据存 `<store_root>/frontdesk-credentials.json`（Unix `0600`），`BotPolicy` 里只存槽位名；解析顺序为槽位（本机存储 → 同名环境变量）→ 供应商默认环境变量（`NIA_FRONTDESK_API_KEY` / `ANTHROPIC_API_KEY` / `OPENAI_API_KEY`）。`model_for_bot` 支持 Anthropic / OpenAI / OpenAI 兼容 / 本地端点，统一包一层 `RetryingModel`；配置不全时工厂返回 `None` 并打 warn。
  - **主会话接管**：`Harness::is_native_frontdesk()` 标记原生 harness；`SessionsEngine::set_native_frontdesk_factory` 装配工厂，`dispatch_inner` 只在 Bot home chat 且 `frontdesk = Native` 时把注册表解析出的 harness 换成 `NativeHarness`，构造失败原样回退；原生模式下 `nia_tools_mode_for_access` 返回 `None`，`drive_run` 跳过 slim harness 专属的 `harness_prompt` 与 `prepare_bot_turn`。
  - **流式写聊天文档 / 中断 / 恢复**：`NativeHarness` 走现有 `drive_run` 事件协议（`SessionStarted` → `TextDelta` → `ToolCall(Mcp bot_*)` → `ToolResult` → `Usage` → `Done`），复用 Loro 文档分段折叠、Working/Idle/Aborted 状态、journal、Stop 中断 token、消息队列与重启 revival（shutdown 截断后重启自动续跑，同一用户消息不重复、工单幂等去重）。
  - **埋点**：沿用 slim Claude 的 `first_word` target 与字段口径（`elapsed_ms`）：`bot.first_token`、`bot.first_text`（带 `chat`/`harness`/`elapsed_ms`）、`bot.tool_round`、`bot.ticket_receipt`（带 `chat`/`ticket`/`reused`/`elapsed_ms`）；另加 `bot.turn_received`、`bot.follow_through_correction`、`bot.cache`、`bot.turn_done`、`bot.turn_metrics`（`TurnMetrics` JSON）、`bot.turn_aborted`、`bot.turn_error`。
- **集成测试 `crates/engine/tests/bot_native.rs`（11 个全部通过）**
  - 既有 5 个：首轮任务板 + 记忆注入与回执；重复 `message_id` 复用已有工单且原话校验生效；notice 回合不能派单但记忆工具可用；历史/工单回查；`maxRounds` 来自 Bot 配置。
  - 端到端真实会话：本地假 Anthropic 端点按 429 → tool_use（`bot_ticket_create`）→ 最终回复返回；验证 429 重试（共 3 次请求）、`x-api-key` 与模型名、用户原话、第三轮请求带回 `tool_result` 与 `tk-1` 回执、工单落账本、聊天文档用户消息/助手流式正文/工具 chip（Mcp `bot`/`bot_ticket_create`、resolved、无错；按产品决定 MCP 输出不落文档）、轮次账本 1 条。
  - 中断：模型吐出部分文本后挂起，`sessions.interrupt` 让文档条目变 `Aborted` 并回到 `Idle`，下一条消息正常开启新轮次。
  - 重启恢复：挂起中 `shutdown`，重开同一数据目录后自动 revival 续跑并完成工单，只建一张工单，用户消息不重复。
  - 上下文超长：首次请求返回 400 `prompt is too long`，折叠重试后成功，且第二次请求消息数严格少于第一次。
  - 缺凭据/端点：原生配置不完整时回退到注册的 harness 并正常出回复。
  - 凭据与工厂：文件权限 `0600`、Bot 序列化不含密钥、槽位/环境变量解析、`model_for_bot` 校验各 provider 必填项。

### 本轮补齐（2026-12-25 续：provider 自动提取 / 记忆完整实现 / ReportPolicy / RPC+UI / 飞书渠道 / BotService）

- **Provider 配置自动提取（减少配置成本）**：新增 `crates/engine/src/bot/provider_sources.rs`，扫描四类本机来源并去重为候选：
  - Claude Code：`~/.claude/settings.json` + `settings.local.json` 的 `env`（`ANTHROPIC_API_KEY` / `ANTHROPIC_AUTH_TOKEN` / `ANTHROPIC_BASE_URL` 与模型字段）；**不读** `~/.claude/.credentials.json` 的订阅 OAuth 凭据。
  - Codex：`~/.codex/config.toml` 的 provider/base_url/env_key 与 `~/.codex/auth.json` 中仅 `OPENAI_API_KEY`（**不读** `tokens` OAuth 字段），且只有官方 OpenAI 端点才回退使用。
  - CCSwitch：以只读方式打开 `cc-switch.db` 读取 `providers`（claude/codex/hermes 的配置），不修改数据库。
  - Magpie：`gateway.json` 的本地地址 + `applied.json`/环境里的当前模型；无凭据时只出无 key 候选（本地端点）。
  - 候选视图只回 `credentialHint`（`••••后四位`），不回密钥；应用候选时凭据只写入本机 `<store_root>/frontdesk-credentials.json` 的 0600 槽位（`frontdesk-<id>`），配置里只存槽位名。
  - 新增 RPC：`DetectFrontDeskProviders` / `ApplyFrontDeskProvider` / `SaveFrontDeskCredential`（拒绝 `Caller::Agent`），桌面端设置页「原生前台」对话框可一键检测、应用候选或手动填写 provider/model/baseUrl/凭据槽位/密钥/最大轮次，并可切回 CLI harness。
- **记忆模块完整实现（参考 Mika）**：
  - `crates/bot`：`bot_memory_meta`（kind/scope/confidence/pinned/status/evidence/source_ticket/created_at/last_used_at/use_count/last_reason）、`bot_task_summaries`、`bot_channel_reply_routes` 三张表与 store 方法；`MemoryKind`（preference/project-rule/verification/failure-pattern/architecture/workflow）、`MemoryMeta`、`TaskSummaryRecord`、`ChannelReplyRoute`；文件层新增 `forget_memory_line`（跨文件移除并追加 `archive.md`）、`replace_memory_line`、`consolidate_duplicates`、`all_memory_lines`。
  - `memory_index.rs`：BM25 召回支持 `shared` 与 `project:` scope 过滤（群聊跳过 Preference/private）、`pinned` 无词项也召回、Preference/项目命中加权、带 `reasons`（pinned/preference/project/term）、默认 6 条/1200 tokens 预算、召回使用统计（`use_count`/`last_used_at`/`last_reason`）。
  - `crates/engine/src/bot/memory.rs`：完整 `entries`/`recall`/`remember`/`forget`/`edit`/`consolidate`/`consolidate_all`/`propose_from_result`/`accept_candidate`；候选自动转正门槛为 `!sensitive && confidence >= 0.9 && 有 evidence && fact 非空且 ≤500 字`；验证命令类事实自动提取并去重/过滤密钥与临时路径；定期巩固（`supervisor.rs` 每 30 分钟 + 启动时 + RPC 手动）去重归档、45 天低置信长期未用归档、完成任务压成任务摘要；`remember`/`forget`/`edit` 均写 `history.jsonl`（可追溯）。
  - 前台工具：`bot_memory_remember`（kind/scope/pinned/evidence）、`bot_memory_search`（带 shared 过滤与命中原因）、`bot_memory_forget`；群聊渠道 `shared=true` 不召回私人偏好；提示词补充 forget 与参数说明。
  - 桌面端设置页新增记忆管理对话框：条目列表（kind/scope/置顶/召回次数/上次召回时间与原因/依据）、筛选、置顶/编辑/忘掉、待审核候选采用/拒绝、任务摘要、立即整理与统计。
- **ReportPolicy 事件回合**：`crates/proto` 新增 `ReportPolicy`（`silent_progress=true`、`wake_on_done=true`、`wake_on_failure=true`、`wake_on_waiting=true`、`merge_window_ms=800`），随 `BotPolicy.report_policy` 持久化到 `report_policy_json` 列并兼容旧库；`reporter.rs` 用进程内合并闸门去重（done/failure 按窗口，waiting 不合并，progress 默认静默仅 debug、显式打开后按合并窗口与 15s 渠道节流；`report_progress` 额外做 1s 轻量节流避免流式 delta 反复查库）；`watcher.rs` 在 `SessionStarted`/`ToolCall`/`TextDelta` 上报进度；桌面端设置页新增事件上报策略对话框（静默进度、完成/失败/等待唤醒、合并窗口）。
- **费用与用量 UI**：原生前台每轮写 `<bot>/home/frontdesk-usage.jsonl`（turnId/at/model/source/metrics/estimatedCostUsd）；新增 `GetFrontDeskUsage` 返回 totals、延迟 P50/P95（`summarize_turns`）与最近轮次；桌面端「用量与费用」对话框显示轮次、token（含缓存读写）、估算费用与有价目轮次占比、无价目提示、首 token/总耗时 P50/P95 与最近轮次明细。
- **RPC / 桌面端接线**：`crates/rpc` 新增 8 个方法常量（Detect/Apply/SaveCredential/GetUsage/ListBotMemory/EditBotMemory/DeleteBotMemory/ConsolidateBotMemory），全部标记 `local_only`；`crates/engine/src/rpc.rs` 实现全部 handler（内存管理写操作拒绝远程/agent 调用）；`apps/zgx/src/bots.rs` 白名单同步；桌面端 `settings_tab.luau` 接入并补 `en.json`/`zh-Hans.json` 共 120+ 条文案；fixture 与 UI 用例覆盖新对话框。
- **飞书渠道接入原生前台**：`feishu.rs::forward_to_bot` 入队后写 `ChannelReplyRoute`（binding/conversation/reply_message_id/thread_id/direct）；原生 harness 用 `frontdesk::message_origin` 按消息 ID 解析来源：`bot-feishu-{sha256}-{header_len}-{uuid}` 切出真实用户原话与可信头部（data-only `channel_context`），本地消息取原话；头部损坏或 notice 一律 `Notice` 无授权；渠道来源 `source=feishu-{sender}`，群聊 `direct=false` 时 `shared=true` 跳过私人偏好；回合成功后在 `deliver_channel_reply` 按路由向 outbox 入队 `kind="bot-reply"`（幂等键 `bot-reply:{message_id}`，沿用 reply_message_id/thread_id）。
- **BotService 抽取**：新增 `crates/engine/src/bot/service.rs`，集中授权/原话校验/工单创建与状态变更/项目解析/记忆操作的共享实现；`NativeToolbox` 全部工具委托给它；RPC `CreateTicket` 与 `BotMemoryRemember` 也改走 service（保留 RPC 侧特有校验与 early fast path）。
- **验证**（本轮实际运行）：
  - `nia-bot --lib`：108 passed。
  - `nia-frontdesk --lib`：39 passed（含新增 `pricing` 测试）。
  - `nia-engine --lib` `bot::provider_sources`（3 passed）与 `bot::reporter`（6 passed）。
  - `nia-engine --test bot_native`：11 passed, 0 failed。
  - `zgx test ui "bots:"`：33 passed, 0 failed（含新增前端原生前台/用量/上报策略/记忆管理 4 条）。

### 仍未做 / 未验证

- **线上实时 A/B（首 token / 首字 / 派单回执 P50/P95 对比）**：按用户要求不做；本地已有同口径埋点与 `TurnMetrics`/`summarize_turns`，配好凭据后可离线采样对比。
- **语音接入**：按用户要求（「除了语音，其余的都接入下」）本轮不做。
- **记忆增强的剩余项**：embedding/同义召回、把重复做法自动升级为项目规则、召回超时降级等设计稿里的可选项未做；整理只做去重/低置信归档/任务摘要；候选自动提取以验证命令类事实为主，其他类型仍可经人工/工具写入；跨设备同步核对未单独验证。
- **渠道**：飞书回复闭环已接到 outbox 并做了幂等键，但未在真实飞书租户上联调；其他渠道（非飞书）仍按原有路径，附件出站未扩展。
- **Provider 自动提取**：用隔离 HOME 的单测覆盖了四类来源、去重、密钥不泄露与 OAuth 不读取；未在你的真实 `~/.claude` / `~/.codex` / CCSwitch / Magpie 数据上实跑验证。
- 新 RPC 的端到端 RPC client 集成测试未单独补（RPC 常量已编译通过，UI 通过 fixture 验证交互；engine handler 编译通过）。
