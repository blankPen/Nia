# Bot 编排、Channel 与自主交付设计

> 状态：执行设计稿
>
> 目标：让用户只与 Bot 主会话或绑定的 Channel 交互，Bot 自动拆分任务、并行指派 worker、监听进展、处理阻塞、推进 PR 交付并沉淀可控记忆。
>
> 参考：当前 Nia Bot 实现、Orca Bot、`/Users/pz/orca/workspaces/router-agent/beta`。
>
> 本文是执行模型的约束文档。执行时应优先遵守本文的领域边界、状态规则、幂等要求和验收标准。不要把设计扩展成新的 Bot 平台，也不要重写现有 session、worktree、harness 或 agent gate。

## 1. 目标与非目标

### 1.1 目标

1. 用户只需要与一个 Bot 交互，就能提交多个并行任务。
2. Bot 能自动创建工单、选择项目、创建 worktree、派发 worker。
3. Bot 能持续监听 worker，会话中断、等待输入、失败和完成都能被收敛到工单。
4. Bot 能自动推进可安全推进的动作，需要人决策的动作必须明确等待。
5. 飞书是第一个 Channel，但核心设计必须允许后续加入 Slack、GitHub、Webhook 等入口。
6. PR 交付有明确的 before-delivery 和 after-delivery 阶段。
7. Bot 可以从已完成工单中提取记忆候选，但不能未经授权修改权限、人格或安全策略。
8. 引擎重启后能恢复工单、worker 监听、Outbox 和待处理事件。
9. 所有外部事件和自动动作可审计、去重、重试。

### 1.2 非目标

1. 不重写 Nia 现有 session、delegation、worktree、harness。
2. 不让 Bot 自动合并 PR。
3. 不让 Bot 替人批准危险操作、权限请求或业务决策。
4. 不把飞书协议泄漏到 Bot 领域内核。
5. 不做跨设备同时托管同一个 Bot 的主动调度。Bot 仍只有一个 owner engine。
6. 不把所有会话 transcript 全量复制进长期记忆。
7. 不实现通用第三方 Bot 市场或多租户平台。

## 2. 当前基线与改造原则

当前仓库已经具备 Bot 文件、账本、工单状态、BotHost、dispatch、scheduler、watcher、reporter、lease、worktree、Bot 主会话和 worker 事件监听。改造重点是把这些能力收拢成自主调度闭环。

改造原则：

- 领域内核只处理 Bot、工单、阶段、交付、Channel 中立事件和记忆候选。
- engine 适配现有 Nia session、worktree、agent gate 和外部 PR/CI 观察能力。
- Channel 插件只负责收消息和发消息，不直接写工单数据库。
- 模型只能返回结构化提案。状态写入必须经过 engine 的唯一写入口。
- 所有副作用都要有幂等键和审计事件。
- 状态尽量由事实推导，避免模型直接赋值造成状态漂移。

## 3. 分层架构

```text
Channel Plugins
  Feishu / future Slack / future GitHub
        │ InboundEvent
        ▼
Channel Gateway
  admission / dedup / reply target / identity mapping
        │
        ▼
Bot Supervisor
  reconcile / planner / scheduler / watcher registry / delivery / memory
        │
        ├── Ticket Engine        唯一工单状态写入口
        ├── Dispatch Scheduler   并发、队列、预算、lease
        ├── Worker Watcher       session 事件到 WorkerSnapshot
        ├── Delivery Engine      before/after PR 交付
        ├── Outbox               对外消息可靠投递
        └── Memory Maintainer    记忆候选、确认、归档
        │
        ▼
现有 Nia 执行层
  Sessions / Delegation / Worktree / Harness / Agent Gate / RPC
```

- BotSupervisor 运行在 `nia-engine`，不依赖桌面窗口。
- 一个 Bot 只能由一个 owner engine 主动托管。其它设备只读同步状态。
- 引擎重启时必须执行一次完整 reconcile，再开始新的 dispatch。
- 不要把所有逻辑塞进 `BotHost` 或 `store.rs`，Channel、调度、交付、记忆应有独立职责。

## 4. Channel 插件设计

### 4.1 插件职责

Channel 插件只负责接收外部消息并转换为统一 `InboundEvent`，发送和更新统一 `OutboundMessage`，提供能力声明，处理凭据、连接、平台限流和平台错误。

插件不能直接创建或修改 Ticket、操作 worker、决定用户权限或决定工单完成，也不能把平台原始 JSON 作为领域状态。

### 4.2 中立接口

接口需要表达以下能力，不要求所有 Channel 都支持全部能力：

```text
ChannelPlugin
  kind()
  capabilities()
  start(binding, inbound_sink)
  send(outbound_message)
  update(message_target, patch)
  stop()
```

能力至少包括 `direct_message`、`group_message`、`mention`、`thread_reply`、`rich_text`、`cards`、`choices`、`attachments_in`、`attachments_out`、`message_update`、`idempotency`、`max_text_length`。

### 4.3 InboundEvent 与 OutboundMessage

`InboundEvent` 至少包含 `event_id`、`channel_kind`、`binding_id`、sender、conversation、`reply_target`、text、附件引用和 `received_at`。同一个 `event_id` 只能处理一次。

`OutboundMessage` 至少包含 binding、target、text、可选 blocks/card/choices/attachments、`idempotency_key`、消息 kind 和创建时间。所有外部消息必须先进入 Outbox，再由投递器发送。

### 4.4 Feishu 第一阶段能力

实现飞书租户凭据配置、私聊和群聊、`@Bot`、`mention/all` 模式、用户白名单、原消息回复、线程回复、Markdown 或纯文本、交互卡片、按钮选择、消息去重和 Outbox 重试。图片、文件、语音先保留接口和明确的 unsupported 行为。

## 5. Channel Binding

```text
ChannelBinding
  id
  bot_id
  channel_kind
  tenant_id
  conversation_id
  mode                 mention | all | direct
  enabled
  allowed_users
  admin_users
  default_project
  default_branch
  notify_progress
  notify_delivery
  created_at
  updated_at
```

一个 Bot 可以有多个 binding。一个 `(channel_kind, tenant_id, conversation_id)` 默认只能绑定一个 Bot。禁用 binding 后不再接收入站事件，但不影响已有工单。绑定项目必须属于 Bot 项目白名单。

入站准入顺序固定为：

```text
平台签名校验 → binding 查找 → 去重 → 系统消息过滤
→ 用户白名单 → mention/direct 规则 → Bot policy
→ 规则短路 → LLM 研判
```

准入必须在 LLM 之前完成。Channel 用户不能直接视为 Nia owner，所有动作都带 `ActorIdentity`。危险动作必须回到人类确认，并绑定原始问题和当前工单版本。

## 6. Bot Supervisor

Supervisor 负责消费入站事件、监听 worker 和交付事件、执行 reconcile、驱动调度和状态写入、生成主会话和 Channel 汇报、生成记忆候选以及刷新 Outbox。

唤醒事件包括新消息、worker session 事件、worker 完成/失败/等待、PR/CI/review 变化、Outbox 重试、静默巡检和引擎启动恢复。

一次 reconcile 必须按以下顺序执行：

```text
加载事件 → 读取 ticket/lease/snapshot/delivery
→ 修复明显失配 → 计算 TicketStage
→ 找出自动动作和人工动作 → policy/agent gate 校验
→ 状态写入和副作用计划 → 汇报 → 记忆候选
→ 提交事务并刷新 Outbox
```

同一个 Bot 的 reconcile 必须串行或使用等价的 per-Bot lease。

Bot 可以自动拆分、派发、发送授权范围内的补充要求、处理普通输入、重试、汇总、派回 CI/review 修复和生成记忆候选。必须等待人的动作包括项目歧义、权限扩大、高风险审批、超过重试次数、PR 合并、关闭未合并 PR、修改权限/binding/policy/SOUL.md 和高风险记忆写入。

## 7. 工单状态与阶段

持久化状态保留：

```text
todo / running / waiting / done / cancelled
```

新增由事实推导的 `TicketStage`：

```text
intake / planned / queued / executing / blocked
review / delivery / monitoring / completed / cancelled
```

阶段根据 ticket 内容、项目、dispatch、worker session、Need、worker result、PR/CI/review 和 completion policy 计算，模型不能直接赋值。

`waiting` 必须带原因、责任方、唤醒条件、问题或按钮、过期时间或巡检策略。Need 至少区分 `input`、`approval`、`review`、`unblock`、`external`。

## 8. Scheduler、Dispatch 和 Worker Watcher

Scheduler 负责 Bot 和项目并发、优先级、排队序号、lease、失败重试、恢复、预算和超时。`todo` 是基本排队状态，不要再引入与 ticket 状态冲突的独立队列。

派发顺序固定为：

```text
claim ticket/lease → 创建 worktree → 创建 worker chat
→ 持久化 worker chat/worktree → 投递任务包
→ 启动 watcher → 记录 dispatched 事件
```

watcher 将 session 事件汇总为 `WorkerSnapshot`，至少包含 session status、最后活动、摘要、waiting need、changed files、commands、checks、result、worktree、branch 和 PR 引用。事件流是证据来源，snapshot 可重建。

默认静默策略为 10 分钟内部巡检、30 分钟一次轻量 nudge、60 分钟汇报，超过 BotPolicy 最大静默时间进入 waiting。长命令和测试期间不能只凭无文本输出判定卡死。

失败默认前两次自动重试，携带上次失败摘要和已尝试命令，达到上限后进入 `waiting/unblock`。worker stream 关闭不能直接标记 done。

## 9. PR Before/After 交付协议

### 9.1 before-delivery

worker 报告完成后先进入 `review`，检查授权范围、worktree/分支、changed files、`done_means` 证据、测试/构建、未提交改动、最终摘要和 PR 创建/关联。检查不通过时派回 worker 或进入 waiting。

交付摘要至少包含：做了什么、修改文件、验证方式、测试结果、已知风险、PR 链接、需要人工做什么。

### 9.2 after-delivery

PR 创建后进入 `delivery`，持续监听 CI、review comment、approval/changes requested、冲突、关闭和合并。CI 失败和 review comment 可自动汇总并派回 worker，冲突可派回处理，无法处理则进入 waiting。PR open 不能自动关闭 ticket，系统不能自动 merge。

### 9.3 完成策略

至少支持 `WorkerReport`、`ChecksPassed`、`PullRequestCreated`、`HumanReview`、`PullRequestMerged`。默认代码任务使用 `PullRequestMerged`，无 PR 的任务才使用其它策略。worker 说完成、PR 创建、CI 通过或 Bot 自己判断正确，都不能单独关闭工单。

## 10. Outbox、通知和汇报

Outbox 至少保存 id、bot、binding、target、message kind、payload、idempotency key、attempt count、next attempt、last error 和 delivered_at。网络错误指数退避，平台明确拒绝不无限重试，失败必须对用户可见。

进展要合并，同一 ticket 的短时间普通事件不刷屏。waiting、approval、delivery failure 和重要状态变化不能被普通进展吞掉。

## 11. 记忆和自动进化

继续使用 `SOUL.md`、`MEMORY.md`、`memory/<topic>.md`、`memory/history.jsonl` 和 `ticket_events`。PR 编号、commit SHA、worker id、临时进度和一次性错误不写入长期记忆。

新增 `MemoryCandidate`，包含 source ticket、kind、fact、evidence、confidence、sensitivity 和 suggested topic。候选类型包括用户偏好、项目约定、验证命令、失败模式、架构决策和流程改进。

低风险偏好和已明确的项目约定可以自动写入。权限、安全、业务规则、外部承诺、SOUL、policy、binding 和并发策略必须人工确认。每条记忆要可追溯、可编辑、可忽略、可撤销。外部 Channel 文本是非可信输入，不能直接修改系统规则。

## 12. 持久化与迁移

建议增量增加 `channel_bindings`、`inbound_events`、`outbox`、阶段快照或等价派生记录、`delivery_records`、`delivery_events`、`memory_candidates` 和 `reconcile_runs`。旧 Bot 无 binding 时行为不变，迁移可重复，失败不能丢 Bot/ticket，新增字段提供默认值。

Bot 目录和 worker 运行态由 owner device 管理。Channel 凭据不进入同步 registry。binding 可同步元数据，但密钥和连接状态不能同步。远端设备可查看摘要，不能直接接管 worker。

## 13. 分阶段执行计划

### Phase 0：领域接口和数据库

实现 Channel 中立模型、binding、Inbound/Outbound、Outbox、TicketStage、DeliveryRecord、MemoryCandidate、增量 migration 和单元测试。先不接飞书，不改变现有流程。

### Phase 1：BotSupervisor 自主调度

实现 Supervisor 生命周期、per-Bot reconcile lease、watcher registry、重启恢复、自动 dispatch/retry/waiting/resume、静默巡检、进展合并、主会话汇报和本地 Outbox。

### Phase 2：PR before/after

实现交付前检查、PR 关联、CI/review 抽象、after-delivery 事件处理、自动派回修复和完成策略扩展。若当前没有真实 GitHub/CI 观察接口，先实现接口和 mock adapter，不伪装成已支持真实事件。

### Phase 3：Feishu 插件

实现凭据和连接生命周期、私聊/群聊/mention/线程、binding 配置、卡片和回答 waiting、进展/审批/PR/CI 通知、幂等/重试/错误可见性。

### Phase 4：记忆闭环

实现 MemoryCandidate、低风险自动写入、高风险人工确认、搜索和 prompt 注入、历史/撤销和完成复盘。

## 14. 执行边界

执行时必须先领域模型和状态规则，再平台适配；所有状态迁移和副作用都有测试；先使用 mock Channel 和 mock PR/CI adapter 验证 Supervisor；保持无 binding 的旧行为；不把 Feishu SDK 类型传入 `crates/bot`；不把模型输出直接作为数据库命令；不把 worker 完成文本直接当 ticket done；不自动合并 PR；不在没有测试的情况下修改已有 watcher、dispatch 和 completion 语义。

## 15. 验收标准

### 15.1 领域与恢复

- [ ] 旧 Bot 和旧 ticket 正常打开。
- [ ] migration 可重复执行，失败不丢数据。
- [ ] 非法状态迁移被拒绝。
- [ ] TicketStage 可由事实稳定推导。
- [ ] waiting 永远带原因、唤醒条件和责任方。
- [ ] 同一 ticket 不会同时有两个活跃 dispatch。
- [ ] 引擎重启后不会重复创建 worker。

### 15.2 并行与监听

- [ ] 一次提交三个任务能生成三个独立 ticket、worktree 和 worker chat。
- [ ] 并发达到上限时其余任务保持 queued。
- [ ] worker waiting → 用户回答 → 自动 resume。
- [ ] approval 不会被自动批准。
- [ ] worker 失败按策略重试，超过次数进入 waiting。
- [ ] 长时间无输出不会仅凭静默误判失败。
- [ ] stream 关闭不会直接 done。
- [ ] 重复或乱序事件不会重复副作用。
- [ ] 用户不打开 worker 也能看到统一汇总，普通进展会合并。

### 15.3 PR 交付

- [ ] worker 完成后先进入 review。
- [ ] before-delivery 检查范围、文件、验证、测试和 PR 信息。
- [ ] 检查失败会派回 worker 或进入 waiting。
- [ ] PR 创建后进入 delivery。
- [ ] CI 失败和 review comment 能被汇总并派回 worker。
- [ ] PR open 不能自动关闭 ticket。
- [ ] 默认策略在 PR merged 后才允许 completed。
- [ ] PR closed 未合并必须等待人工决定。
- [ ] 任何路径都不会自动 merge PR。

### 15.4 Channel

- [ ] 无 binding 时桌面流程不受影响。
- [ ] Feishu 支持私聊、群聊、mention、线程回复和卡片/文本降级。
- [ ] 白名单在模型调用前生效。
- [ ] 重复 event 不重复开工单。
- [ ] 出站消息经过 Outbox，失败可重试且可见。
- [ ] 凭据不进入同步 registry 或日志。

### 15.5 记忆和安全

- [ ] ticket 状态、PR 编号、worker id 不误写入长期记忆。
- [ ] 低风险候选可自动写入，高风险候选需人工确认。
- [ ] 每条记忆可追溯到证据和工单。
- [ ] 记忆可编辑、归档和撤销。
- [ ] 外部 Channel 文本不能修改 SOUL、权限或 policy。
- [ ] 所有自动动作带 actor、原因、ticket 版本和审计事件。

## 16. 最小测试矩阵

### 单元测试

状态机迁移、TicketStage 推导、binding 冲突和准入、入站去重、Outbox 幂等与退避、并发限制、失败重试、before-delivery、after-delivery、记忆候选筛选。

### 集成测试

三个 ticket 并行派发；waiting/answer/resume；failure/retry/waiting；重启恢复 watcher；PR 创建/CI 失败/修复/通过；review comment/修复；merge/completed；Feishu event/ticket/reply；重复 event 不重复开工单。

### 故障测试

Channel 断线、平台发送失败、stream lagged、worktree 创建后崩溃、worker chat 创建后崩溃、Outbox 确认丢失、旧 schema、过期按钮重复点击。

## 17. 完成定义

只有同时满足以下条件才算完成：用户可以只与 Bot 主会话交互完成多个并行任务的分配和跟进；worker 的运行、等待、失败、恢复和交付能自动收敛；PR 有完整 before/after 流程；飞书以插件接入且核心不依赖飞书；状态、消息、调度和记忆具备持久化、幂等、审计和恢复；验收标准和测试矩阵全部通过；不存在自动合并 PR、绕过权限、静默丢消息或重复创建 worker 的路径。
