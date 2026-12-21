# Bot 编排执行任务清单

本文配合 `2026-12-21-bot-orchestration-design.md` 使用。执行模型应按阶段完成，每个阶段结束后先跑对应验收，再进入下一阶段。

## 执行规则

- 先读设计文档，再读当前 `crates/bot` 和 `crates/engine/src/bot` 的实现。
- 不大规模重写已有 Bot。优先新增独立模块，再由现有入口接入。
- 每个任务只处理一个领域问题，避免同时修改 UI、协议、engine 和 Channel。
- 先写领域单测，再写 engine 集成测试，最后接真实平台。
- 任何无法实现的真实外部能力，先保留接口和 mock adapter，不能伪造成功状态。
- 完成每个阶段后更新测试和迁移说明。

## Phase 0：领域基础

### T0.1 Channel 中立模型

建议位置：`crates/bot/src/channel/`。

实现：ChannelKind、ChannelBinding、ChannelCapabilities、ChannelUser、ConversationRef、ReplyTarget、InboundEvent、OutboundMessage、DeliveryReceipt。

必须验证：模型不引用飞书 SDK，serde/数据库序列化稳定，未知能力和未知字段可安全处理。

### T0.2 Binding 存储和唯一性

建议位置：`crates/bot/src/store.rs` 及 migration。

实现：binding 增删改查、启停、默认项目/分支、允许用户和管理员。对 `(channel, tenant, conversation)` 建唯一约束或等价的事务检查。

必须验证：重复绑定被拒绝，禁用不删除历史，旧 Bot 无 binding 可正常打开。

### T0.3 Inbound 去重

实现事件接收记录、处理状态、失败原因和重放策略。

必须验证：同一 event 重复投递只产生一个处理结果，处理失败可以重试，不会重复开 ticket。

### T0.4 Outbox

实现持久化 Outbox、幂等 key、状态、指数退避、最大重试和人工可见错误。

必须验证：业务事务提交后才有出站任务，重复 reconcile 不重复发送，同一消息发送失败可恢复。

### T0.5 TicketStage

实现阶段枚举和纯函数推导，不让模型直接写 stage。

必须验证：每种 worker、Need、PR、CI、review 组合都有稳定结果，已有 ticket 能推导出阶段。

### T0.6 Delivery 与 MemoryCandidate 模型

实现 delivery record/event、PR/CI/review 的中立类型、MemoryCandidate 和审批状态。

必须验证：短期状态和长期记忆字段分离，所有候选能保留证据来源。

## Phase 1：自主调度

### T1.1 BotSupervisor 生命周期

建议位置：`crates/engine/src/bot/supervisor.rs`。

实现 per-Bot supervisor、启动/停止、唤醒队列和单 Bot 串行 reconcile。

必须验证：引擎启动后 supervisor 运行，停止后不再产生副作用，同一 Bot 不并行 reconcile。

### T1.2 Reconcile

实现读取事件、读取 ticket/lease/snapshot、修复失配、计算阶段、生成动作计划和提交结果。

必须验证：重复执行同一输入结果不变，崩溃重启后能继续处理。

### T1.3 Scheduler 接入

接入现有 dispatch、lease 和 worktree。不要另起与 ticket 冲突的任务队列。

必须验证：Bot 级和项目级并发限制、排队顺序、重复 dispatch 防护和中间崩溃恢复。

### T1.4 WorkerSnapshot 和 watcher registry

把现有 watcher 的事件聚合成 snapshot，建立 ticket → worker watcher 的恢复注册表。

必须验证：事件重复、乱序、lagged、stream close、引擎重启都能得到明确结果。

### T1.5 Waiting / Resume

统一普通输入、审批、review、unblock、external 的 waiting 处理。

必须验证：普通输入能自动恢复，审批不能自动通过，回答旧问题不会覆盖新版本。

### T1.6 静默巡检和进展合并

实现配置化静默阈值、轻量 nudge、长任务保护和通知合并。

必须验证：不会因为编译或测试无文本输出而误判失败，重要状态不会被合并吞掉。

### T1.7 Bot 主会话汇报

统一 ticket 摘要、waiting、失败、恢复和完成候选消息。桌面端先复用现有 Bot 主会话。

必须验证：用户不打开 worker 也能得到足够信息，并可执行回答、取消、重试和查看详情。

## Phase 2：PR 交付

### T2.1 before-delivery

实现授权范围、文件、验证、测试、未提交改动、最终摘要和 PR 关联检查。

必须验证：worker 完成文本不能直接 done，检查缺失能派回 worker 或进入 waiting。

### T2.2 PR/CI/review adapter

定义中立接口。已有真实实现则接入，没有则先 mock。不得在没有事件来源时伪造 CI 通过或 PR 合并。

必须验证：同一 PR 事件幂等，事件丢失可通过重新读取状态恢复。

### T2.3 after-delivery

实现 CI 失败、review comment、changes requested、冲突、PR close、PR merge 的处理。

必须验证：失败和 review 能派回 worker，PR open 不关闭 ticket，PR close 未合并进入 waiting。

### T2.4 CompletionPolicy

扩展 WorkerReport、ChecksPassed、PullRequestCreated、HumanReview、PullRequestMerged，并保证默认代码任务使用 merged 策略。

必须验证：不同策略的关闭条件清晰，任何路径不自动 merge。

## Phase 3：Feishu

### T3.1 凭据和插件生命周期

实现凭据读取、签名校验、连接启动、断线重连和停止。凭据不得进 registry、普通日志或工单 payload。

### T3.2 入站消息

实现私聊、群聊、mention/all、用户白名单、binding 路由、原消息和线程引用。

必须验证：未授权用户在 LLM 前被拒绝，无关群消息不产生 ticket，重复 event 不重复处理。

### T3.3 出站消息

实现纯文本、Markdown、卡片、按钮、线程回复和不支持能力时的文本降级。

必须验证：消息全部经过 Outbox，平台错误可见且可重试。

### T3.4 Waiting 和审批交互

实现回答普通问题、确认 review、拒绝审批、取消 ticket、重试 ticket。按钮必须带 ticket/version/idempotency 信息。

必须验证：过期按钮不会执行旧动作，审批操作必须验证人类身份和当前版本。

### T3.5 Binding 配置入口

通过现有 RPC/UI 或等价管理入口实现新增、编辑、禁用和测试连接。先保证 engine API 可用，再做 UI。

## Phase 4：记忆

### T4.1 候选生成

在完成、失败复盘和用户明确偏好时生成候选，保留证据和置信度。

### T4.2 候选确认

实现低风险自动写入和高风险人工确认，支持接受、编辑、忽略、归档和撤销。

### T4.3 Prompt 注入

实现受长度限制的记忆读取、主题检索和不可信内容隔离。记忆不能成为权限指令。

### T4.4 复盘

实现完成工单的简短复盘，区分一次性状态和长期经验。

## 最终执行验收

- [ ] T0–T4 所有单元、集成和故障测试通过。
- [ ] 旧 Bot、旧 ticket、无 binding 桌面流程回归通过。
- [ ] 三任务并发、waiting/resume、失败重试、重启恢复通过。
- [ ] before/after PR 交付链路通过。
- [ ] Feishu 重复消息、线程回复、卡片回答和 Outbox 失败恢复通过。
- [ ] 记忆候选、人工确认、撤销和提示词注入通过。
- [ ] 日志和审计可以定位 bot、binding、ticket、worker、delivery 和 action。
- [ ] 没有自动合并、绕过审批、重复 worker、重复开单和静默丢消息路径。

## 已落地入口

- `crates/bot/src/channel.rs`、`store.rs` 提供中立 Channel、binding、入站去重、Outbox、delivery 和 memory 持久化。
- `crates/engine/src/bot/supervisor.rs` 在引擎启动和周期 tick 执行 reconcile、调度和 Outbox 刷新。
- `crates/engine/src/bot/feishu.rs` 是 Feishu adapter。可选 loopback webhook 由 `NIA_FEISHU_WEBHOOK_ADDR`、`NIA_FEISHU_WEBHOOK_BINDING_ID`、`NIA_FEISHU_VERIFICATION_TOKEN` 开启。
- Feishu 出站凭据来自 `NIA_FEISHU_APP_ID`、`NIA_FEISHU_APP_SECRET`，可用 `NIA_FEISHU_API_BASE` 指向测试网关。
- RPC 管理入口为 `UpsertBotChannel`、`ListBotChannels`、`DeleteBotChannel`、`ReviewBotMemory`、`AcceptBotMemoryCandidate` 和 `BotDeliveryEvent`。

## 当前实现边界

- `BotDeliveryEvent` 已提供稳定的 PR、CI、review、关闭和合并事件入口，并复用现有 `CheckoutChangeRequests` GitHub provider 做 worktree/branch 轮询。没有外部事件来源时不会伪造 CI 通过或 PR 合并。现有 GitHub provider 已读取 mergeability 并生成冲突事件，新增 provider 需要填充相同的 mergeability 信号。
- Channel 绑定与记忆审批已经有 engine RPC 管理入口，桌面端 UI 还没有专门的配置页面。
- Feishu webhook 是 loopback HTTP listener，生产部署需要放在 TLS reverse proxy 后面。凭据只从环境变量读取，不写入 registry、ticket payload 或日志。
- 新工单仍兼容历史 `WorkerReport` 默认策略。需要强制 PR 合并的代码任务应显式传入 `completionPolicy: pull-request-merged`，以避免改变旧数据语义。
- `Need` 已结构化保存 `responsible`、`wakeCondition` 和可选 `expiresAt`，旧 ledger 会回填 owner 与 supervisor patrol 默认值。当前巡检由 Supervisor 周期 tick 驱动，尚未提供单独的过期定时器 UI。
