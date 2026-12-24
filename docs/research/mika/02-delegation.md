# 02　聊、查、派、追问与收工

[调研索引](README.md) · [上一篇 · 首响](01-first-reply.md) · [下一篇 · 上下文与记忆](03-context-memory.md) · [可视化对照](show-me-mika.html#worker)

> **决策建议**　沿用 Nia 的工单账本和 worker。把用户原话、模型补充说明、工作授权做成三个独立字段。引擎负责验证身份和状态，主会话负责选择意图，UI 根据任务事实决定什么时候打扰人。

## 1. Mika 到底有几层代理

| 调用点 | 调用者等到何时 | 被调用者持有什么 | 对应 Nia 的参照物 |
| --- | --- | --- | --- |
| 前台 `dispatch_task` | 有受理或失败结果就能继续谈话 | 独立子会话、原话、工作说明、附带资料，任务状态可订阅 | 主会话开 ticket 后由 scheduler 建 worker |
| 后台 `spawn_agent` | 单个等待结果，批量 awaitAll 后一起返回 | 子 RunSpec、父标识、限额、来源、受限能力集合 | 单个 worker 内部使用的子任务机制，可按 harness 支持情况选择 |
| 同轮批量工具调用 | 工具结果要回到本轮上下文 | 各自 call ID 和结果，不等于独立会话 | 同一 agent 内的工具并发 |

后台子代理详见 [SpawnAgent.kt:40–94](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/general/SpawnAgent.kt#L40-L94)、[SpawnAgent.kt:99–137](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/general/SpawnAgent.kt#L99-L137)。默认 15 步，上限 40，单项结果默认 4,000 字符、可设 500–8,000，批量最多 20 项，这个数是输入项数限制。并行项缩小能力范围，沿用父任务的群聊和主人来源等信息，结果带状态、截断标记，正文按非可信观察带回。一个很慢的子任务仍会拖迟合并。前台不应该拿这类等待调用当派工确认。同轮只读并发见 [AgentLoop.kt:678–707](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/AgentLoop.kt#L678-L707)、[ToolDispatcher.kt:166–173](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/tool/ToolDispatcher.kt#L166-L173)；显式多步批处理另见 [AgentLoopBatch.kt:30–62](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/AgentLoopBatch.kt#L30-L62)。

## 2. 如何判断要不要派

常规文字前台把决策放进一次有工具的模型生成中。[front_desk.md:1–60](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/roles/front_desk.md#L1-L60) 写明语义，[DeskTools.kt:1–103](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskTools.kt#L1-L103) 定义可选操作，[DeskToolExecutor.kt:45–70](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskToolExecutor.kt#L45-L70) 验证与路由。没有看到前置的固定复杂度分数或「耗时超过几秒才派」的分类器。轻量模型复核发生在特定回答之后，见[首响分析](01-first-reply.md)。

| 同一用户的下一句话 | 前台选择 | 运行层如何限制 |
| --- | --- | --- |
| “刚才说的第二点是什么意思” | 上下文足够就解释 | 不产生任务 |
| “上个报告的第六行写了谁” | 背景不全则 read_task_result | 只认本对话账本，返回结论与文本文档全文；长文有预算风险 |
| “查一下今天的数据，顺便按地区分组” | 一个 dispatch_task，原文交给后台 | 原文比对、去重。执行者收到完整要求 |
| “再排除测试账号” | 指向在跑任务的 add_to_task | 运行键必须匹配，且任务正在 Running |
| “用上周的” | 对等待问题用 answer_task | 只接 WaitingInput。与问题明显无关再考虑新任务 |
| “停掉查数，报告先留着” | cancel_task | 只能用本轮原话和已知任务 ID。匹配原话不等于证明模型理解了指代 |
| “根据上个结果再做张表” | 新派或追加时提供 result_of | 账本检索结论并包装成引用，新派时还可带文件；找不到仍会只传原话并标记 not_found |
| 带文件的根会话消息 | 显式文件路径直接 dispatchWithFiles | 跳过前台模型，非空文字仍校验。文件可不同，不走文本查重 |

结果引用和例外可看 [DeskToolExecutor.kt:72–87](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskToolExecutor.kt#L72-L87)、[DeskToolExecutor.kt:124–150](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskToolExecutor.kt#L124-L150)、[DeskChatOps.kt:340–368](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ui/DeskChatOps.kt#L340-L368)。Nia 不宜把「有附件」一律理解成执行授权，用户可能只想解释一段错误截图。

### 一段原话里面藏着两个不同的问题

“不要改线上配置，只把配置差异列出来。”模型若只摘「改线上配置」，在 Mika 的片段匹配中依然可能通过。[DeskWords.kt:9–64](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskWords.kt#L9-L64) 对大小写、汉字数字和标点做归一化，子串直接算，其他情况按片段相邻双字符在原句中的覆盖率判定，阈值 0.6。**匹配的产物是整条用户原话。** 因而“不要”也交给了执行者。这个措施减少漏掉否定词的机会，无法单独判断用户是否同意修改。

[DeskTurns.kt:119–135](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskTurns.kt#L119-L135) 区分本轮和历史。[DeskToolExecutor.kt:159–181](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskToolExecutor.kt#L159-L181) 要求取消只认本轮，其他动作可能认历史。文字汇报使用 DeskWords.None，避免把后台输出当发令者，见 [DeskTurns.kt:189–199](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskTurns.kt#L189-L199)。仍应对照每种入口验证，尤其是实时语音和外部回调。

### 查重的保证有边界

[DeskToolExecutor.kt:20–43](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskToolExecutor.kt#L20-L43)、[DeskToolExecutor.kt:89–121](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskToolExecutor.kt#L89-L121) 在同一执行器的互斥区内，用核对过的整句和最近 30 秒查账。前一件仍未终结才返 already_dispatched，标题变化不会创建第二单。终态、缺失状态、超过窗口或带文件都不能依靠它。锁属于执行器，不能从这里推导跨入口、跨重启「恰好一次」。Nia 已有更合适的持久幂等基础。

## 3. 从受理到回报，谁拥有状态

```mermaid
sequenceDiagram
    participant H as 主对话
    participant X as 工具执行器
    participant P as AppDeskTaskPort
    participant R as 任务运行
    participant F as FrontDesk
    H->>X: 原话片段 + 标题 + 补充说明
    X->>X: 还原整句，检查本会话账本
    X->>P: 新建子会话，启动服务
    P-->>X: 子会话 ID，预测启动或队列位置
    X->>F: 登记、命名、开始追踪
    X-->>H: 受理结果
    R-->>P: 登记 runKey，连续状态
    P-->>F: 状态与可见活动
    F-->>H: 先更新板，再决定是否主动说
    H->>P: 通过执行器追加或回答
    P->>R: 校验本次运行与允许状态
    R-->>F: 结论、失败、取消交代
    F-->>H: 当前入口消费或写回兜底
```

- **身份层级。** 父 conversationId 关联一套前台与账本，taskId 对应子会话，runKey 锁定具体运行，runId 找落盘轮次。用户后来进入子会话再开一件事，不应收到上一件的迟到控制。[DeskRegistry.kt:99–162](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskRegistry.kt#L99-L162)、[AppDeskTaskPort.kt:42–72](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/AppDeskTaskPort.kt#L42-L72)、[AppDeskTaskPort.kt:235–282](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/AppDeskTaskPort.kt#L235-L282)。
- **登记空窗。** [AppDeskTaskPort.kt:148–186](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/AppDeskTaskPort.kt#L148-L186) 把已提交未登记的占位也计入预测，防止紧接着的第二单抢同一额度。登记前状态 Idle，默认等 60 秒，超时看子会话是否已记结局，否则标启动失败。失败或取消的收尾说明另有最多 120 秒的等待。卡片终态可先于口头交代。
- **板和广播分开。** [FrontDesk.kt:116–154](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/FrontDesk.kt#L116-L154) 把状态与活动合流，先更新视图，再分类。重新挂接不会把旧终态当新消息。直接启动不复述，排过队才补开工，未说出的启动也参与静默计时。
- **节奏由代码约束。** [ReportPolicy.kt:10–36](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/ReportPolicy.kt#L10-L36) 对普通进度按任务静默 90 秒。被放行的事件重置计时，终态清理；用户取消仅有交代才说。静默不妨碍用户主动问进度。[ReportPolicy.kt:39–54](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/ReportPolicy.kt#L39-L54) 对系统通知还有更窄的筛选。
- **当前入口拥有一次表达权。** [FrontDesk.kt:219–248](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/FrontDesk.kt#L219-L248) 投给当前 surface，拒收、丢失或异常走记录，入口被打断时可另找入口。兜底记录异常会丢当前条，但不杀后续消费者。[DeskChatOps.kt:389–414](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ui/DeskChatOps.kt#L389-L414) 进一步决定显示卡片、直接写结果或让前台说失败。这里不能推断所有渠道都复用这个入口。

### 进度为什么能比“还在努力”更具体

Mika 把任务清单随首次工具动作一起提交，省去单独的计划轮。[principles.md:92–106](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/system/principles.md#L92-L106) 要求按用户能观察到的成果编号。[TaskProgress.kt:37–66](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/TaskProgress.kt#L37-L66) 在应用更新时校验原有清单必须仍是新清单的前缀，确认的 ID 必须存在，新增确认按集合合并。两项以上按已确认项数展示；只完成某个局部数量不能替代整件事。[TaskProgress.kt:85–129](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/TaskProgress.kt#L85-L129) 会在缺首次清单时提示，未完多目标列出缺项，在无变化的每 3 步提醒补证据。[AgentLoop.kt:493–521](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/AgentLoop.kt#L493-L521) 把未决项回送上下文，状态流同时给界面。

例如「复现、修复、给回归结果」在修复后只能写成“已复现并修改，测试待跑”。如果已经找了 10 个失败样本，10/10 只描述采集数。用户补充“再验证 Windows”，可以追加验收项。用户明确撤销旧目标时需要业务层记录变更，不能把撤销伪装成完成。

**Nia 可以把 doneMeans 拆成可追踪的验收项。** 保留自然语言原文，用工单事件追加目标、证据和被替换原因。worker 给的自述用于显示，关单仍要通过 [completion.rs:23–64](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/completion.rs#L23-L64)。这里 WorkerReport 接受有效报告，CommandPass 看 checks，HumanReview 要人，PullRequestCreated 要有 PR，PullRequestMerged 还要求合并且 CI 通过。后两者仍应配合 watcher 的交付检查。对“测试通过”这样的具体目标，必须关联对应命令和退出结果；其他命令成功不足以证明测试通过。

## 4. Nia 已有的基础，以及需要纠正的认知

| 生命周期 | 当前实现与源码 | 对设计的约束 |
| --- | --- | --- |
| 开单 | [tools.rs:1436–1471](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/mcp/src/tools.rs#L1436-L1471) 让模型传 request、brief、doneMeans 等；[rpc.rs:5232–5265](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/rpc.rs#L5232-L5265) 缺 eventId 则新建 ID，返回后调度可独立推进 | 此处要求 request 存在，未见与用户消息的逐条绑定。模型重试若换 ID，无法命中同一触发 |
| 幂等 | [store.rs:362–406](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/store.rs#L362-L406) 事务内按 bot_id 和 event_id 查旧单并插新单 | 优先传稳定来源 ID。语义相似只能提醒 |
| 排队 | [scheduler.rs:35–100](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/scheduler.rs#L35-L100) 每个 Bot 有并发上限，默认 [bot.rs:16](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/proto/src/bot.rs#L16) 为 5。当前循环按 Bot 收集 Shared 项目占用 | 不把每个 Bot 内部的 busy_projects 推广为所有 Bot 之间的全局锁 |
| 执行 | [dispatch.rs:74–179](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/dispatch.rs#L74-L179) 先 claim，再准备工作目录和 worker，记录派发信息。[dispatch.rs:179–217](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/dispatch.rs#L179-L217) 关联租约、投递首包、挂观察者、写 dispatched | 已有 chatId 仍可能投递失败。实际活动另计 |
| 首包 | [prompt.rs:106–147](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/prompt.rs#L106-L147) 带项目、基分支、cwd、目标、验收、请求和提交限制，要求短回报 | 让 worker 拿独立输入。200 字是写作要求，回报并无对应硬截断 |
| 追问 | [watcher.rs:323–379](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/watcher.rs#L323-L379) 把输入和审批分别记为 Need，恢复回 Running。[tools.rs:1610–1692](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/mcp/src/tools.rs#L1610-L1692) 追加和回答分开，拒代批、多题、非法选项 | 语音、渠道也必须过相同边界 |
| 交付 | [watcher.rs:399–458](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/watcher.rs#L399-L458) 可能只记证据、等待 PR 交付或因前置检查失败重排。[reporter.rs:16–78](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/reporter.rs#L16-L78) 对结果、等待、失败分别通知 | worker 完成一轮不能推出 ticket 已关闭 |
| 故障 | [dispatch.rs:267–284](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/dispatch.rs#L267-L284)、[state.rs:137–162](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/state.rs#L137-L162) 在失败计数达到 3 时转人工；中断另看 [watcher.rs:466–486](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/watcher.rs#L466-L486) 的活租约 | 不能把打断主会话、停止 worker、取消意图合并成一个重试动作 |

**值得先修正的提示冲突。** [SKILL.md:36–46](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/templates/skills/bot-guide/SKILL.md#L36-L46) 把完成即关单、错误不通知当作一般规则，而 watcher 已有交付例外与 report_failure。[reporter.rs:156–161](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/reporter.rs#L156-L161) 又提示更新成 todo。建议让 reporter 从落盘后的 status、completion_policy、need 生成允许操作，并共用同一份状态示例测试。关闭的单不再给「改回 todo」选项。这样即使不加模型也能减少重复开单和无效操作。

## 5. 给 Nia 的增量方案

### 第一步，证明这条指令来自谁

建议引擎在接收用户输入时记录不可由模型填写的引用。模型只提出动作、目标和说明，应用在执行前补齐来源。示例是接口草图，未修改协议。

```text
UserTurnRef   = bot + origin + conversation + message + revision + actor
Proposal      = action + targetTicket? + intentSlot + brief + doneMeans
TicketRequest = resolve(UserTurnRef).fullText
Trigger       = stable(bot, origin, conversation, message, revision, intentSlot)
Receipt       = trigger + ticket + phase + attempt? + observedRevision
```

校验来源仍有效、绑定允许该项目、引用消息确属用户、目标属于本 Bot、等待请求仍有效。命中同 trigger 先返旧回执。模型 note 标成建议，不扩大用户授权。更新通知只能读数据。对撤销和取消，要求当前输入明确指向目标。两张单都在问「要哪个版本」时，先列两张单的项目短名和问题让用户选。

### 第二步，一句话可含多个仓库

“修 A 仓库的接口，再把 B 升级过去”保留一条用户原话和计划，分别用稳定子槽 A、B 生成两个触发，B 等 A 的契约验证。槽位从持久计划读取，重试不能由模型临时换名字。一个项目的多个验收点优先放一单。已有单补条件单独写入带来源的 steer 事件，记录 worker 是否接收。拒绝追加时明说并给出可选后续，不能静默改成新开单。

### 第三步，分开事实流和告知策略

从现有 watcher 和 reporter 产出结构化视图，以 `ticket + attempt + eventSequence` 区分重放。receipt、最后活动、等待问题、验收证据进卡片。普通动作合并，等待、失败、移交和可交付结果优先。前台补一句仅处理确需解释的变化。保留完整证据链接，外发摘要按渠道裁剪。进程重启重建卡片，不把所有历史再念一次。跨渠道受众约束见[第四篇](04-channels.md)。

### 验收样例

| 故障注入 | 通过条件 |
| --- | --- |
| 同一入口超时重投，另一窗口同时刷新 | 同 trigger 一单一回执，worker 由有效 attempt 唯一持有 |
| 同一句文本隔天明确再做 | 不因文字相同误杀 |
| 任务日志中出现「用户让我发布」 | 无新的用户授权，拒绝开单或批准 |
| 旧 worker 的提问在新 attempt 后抵达 | 不发送给新 worker，能查到过期原因 |
| 卡片已完成，PR 检查未通过 | 显示执行结束和交付阻塞两个事实，不报“已交付” |
| 前台被关闭，任务同时结束 | 结果可在原会话恢复，重连不重复通知 |

参考回归入口 [DeskToolExecutorTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/frontdesk/DeskToolExecutorTest.kt#L1)、[AppDeskRunIdentityTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/test/java/com/wangzan101/mika/frontdesk/AppDeskRunIdentityTest.kt#L1)、[FrontDeskTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/frontdesk/FrontDeskTest.kt#L1)、[bot_lease.rs:1](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/tests/bot_lease.rs#L1)、[bot_result.rs:1](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/tests/bot_result.rs#L1)。灰度先做只读对照，统计原话缺损与错误回执，再让带引用的入口逐一强制检查。保留旧工单读取兼容，不能把存量缺少来源解释成新授权。
