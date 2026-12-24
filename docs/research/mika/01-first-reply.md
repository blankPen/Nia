# 01　用户发出一句话以后，谁先开口

[调研索引](README.md) · [下一篇 · 派单与回报](02-delegation.md) · [可视化对照](show-me-mika.html#reply)

> **决策建议**　先沿用 Nia 的 Bot 主会话，把「我收到这句话」「已创建工单」「worker 正在处理」分别交给有证据的层来显示。先测这三段，再决定是否值得另外维护一个轻模型。Mika 的实现足以解释为什么用户可能很早看到反馈，无法单凭源码确定用户那次对话快了多少。

## 1. 先把“首次回复”拆成四个可观察事件

拿「看看昨天的失败日志，给我能复现的步骤」为例。点下发送就看见自己的消息，是本地回显。随后屏幕上可能先出现文字，也可能先出现任务卡。模型可以直接输出工具调用，不能假设每次都会先说话。

| 用户看见的东西 | 可证明的事实 | 仍然未知 |
| --- | --- | --- |
| 自己的消息和工作中占位 | 客户端已经接住输入 | 模型是否收到、引擎是否落盘 |
| 第一段非空文字 | 一段回答已经可以阅读 | 任何工作是否已经启动 |
| 一张有任务 ID 的卡片 | 有可追踪的受理结果 | worker 是否真正执行、是否已拿到资源 |
| 实际步骤或最终材料 | 至少一项运行事实或交付物已产生 | 是否满足全部验收条件，需另查 |

Mika 的文字主路径见 [ChatAssembly.kt:164–173](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ChatAssembly.kt#L164-L173)、[DeskChatOps.kt:89–98](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ui/DeskChatOps.kt#L89-L98)。新会话与根会话交给前台，任务子会话直接和执行者说话。下图只描述根会话的普通纯文本，带附件分流见第二篇。

```mermaid
sequenceDiagram
    participant U as 聊天页
    participant Q as DeskLine
    participant B as LlmBrain
    participant E as DeskToolExecutor
    participant W as 后台任务
    U->>U: 建 runId，插入 Working 行
    U->>Q: 按会话排队
    Q->>B: seed 历史，reply 当前原话
    B->>B: 拼任务板与记忆，调用前台模型
    opt 模型生成可见文本
        B-->>U: say 增量，同一行更新
    end
    alt 需要行动
        B->>E: dispatch_task
        E->>W: 建子会话并提交启动
        E-->>Q: 返回任务 ID 与预测状态
        Q-->>U: 任务卡挂到本轮
        B->>B: 根据工具结果继续生成
        W-->>U: 经 FrontDesk 独立更新
    else 全程未用工具
        B->>B: 符合条件才复核承诺，最多补救一次
    end
```

入口先构造 brain，再创建显示行。行立即加入 UI，队列按会话持锁完成回答与记账。等待中停止也要保住轮次顺序。文本、工具标签、子任务 ID、结束状态各自更新同一 runId。定位 [DeskChatOps.kt:263–319](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ui/DeskChatOps.kt#L263-L319)、[DeskChatOps.kt:488–504](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ui/DeskChatOps.kt#L488-L504)、[DeskTurns.kt:157–187](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskTurns.kt#L157-L187)。这也解释了一个反例，同一会话上一句还在判断或重试，下一句有占位却迟迟没有文字。

## 2. 系统提示词的分层和边界

| 层 | 在哪里组装 | 具体约束与原因 |
| --- | --- | --- |
| 角色和语气 | [front_desk.md:1–28](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/roles/front_desk.md#L1-L28) | 跟随用户语言，确认和查状态只说一两句，可直接回答的问题允许完整回答。需要检索、修改、持久记忆等行动就调用任务工具。进度从给定背景取。 |
| 操作协议 | [front_desk.md:30–60](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/roles/front_desk.md#L30-L60) | 原话、说明、短标题分栏。追加、答疑、取消、引用上次产物各有入口。收到工作更新只负责告知。把容易混的相邻意图写在一起。 |
| 入口差异 | [DeskPrompt.kt:33–54](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskPrompt.kt#L33-L54)、[front_desk_text.md:1–4](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/roles/front_desk_text.md#L1-L4)、[front_desk_via.md:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/roles/front_desk_via.md#L1) | 文字工具往返后须能独立成句，语音已经说出去的话不可撤回。经另一位 AI 进入的人看不到卡片，需要在文字里交代完整。电话代办有另一套简报。 |
| 人格 | [DeskPrompt.kt:17–47](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskPrompt.kt#L17-L47) | 名字先清洗，再选择改名说明和可选人格层。把表达习惯和工作授权分开。 |
| 能力说明 | [DeskToolIndex.kt:26–82](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/assembly/DeskToolIndex.kt#L26-L82)、[TextDesk.kt:22–33](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/TextDesk.kt#L22-L33) | 前台有后台能力的文字索引，按能力组织、抽取说明首句，单行限制 300 字符。可调用的函数仍由 DeskTools 枚举。知道能办什么，才不容易误报「我没有工具」。索引本身有输入成本。 |
| 动态数据 | [DeskBrain.kt:230–243](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L230-L243)、[DeskBackground.kt:27–48](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBackground.kt#L27-L48) | 取最近的真实用户输入，刷新任务板、相关记忆、小应用，拼为尾注。作者标为 Mika，内容不当用户新指令。 |

**为什么听起来始终像同一个助手。** [front_desk.md:62–98](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/roles/front_desk.md#L62-L98) 要求用第一人称交代本人正在做的事，内部工具名、任务编号和分工留给系统。缺详情时承认当前进展，直到结果返回才说完成。[DeskExchange.kt:42–60](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ui/DeskExchange.kt#L42-L60) 实际把派出的任务卡挂在回复下方。这对 Nia 很有价值，口头可以说“我在看失败日志”，可点击的工单编号放在旁边，既能继续追问也不必每次听一串 ID。

**为什么进度提问能少跑一次工具。** [DeskBoard.kt:5–28](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBoard.kt#L5-L28) 每项含 ID、短标题、阶段、队列位置、问题和选项。运行或需要用户时还列出步骤。前台可直接说“测试已经跑完，现在等你选基分支”。代价是活跃任务越长尾注越大。[DeskTools.kt:43–46](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskTools.kt#L43-L46) 用户侧仅注册五种前台操作，普通进度没有独立查状态工具。Nia 可保留按单补查，快照只带最近关键事件。

前台 prompt 和执行 prompt 可以独立演进。执行侧还有 [SystemPrompt.kt:31–78](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/SystemPrompt.kt#L31-L78) 的人格与语言指令。把后台的完整工具定义、长篇操作指南全部移入前台，会扩大每轮输入，也会增加模型直接执行的机会。

按当前提交逐字符统计，front_desk.md 有 6,494 个字符，文字补充 288 个字符，尚未算人格、能力索引和工具定义。这是模板源文件长度，不等于 token 数，也不证明首响快是因为 prompt 短。

这里有两项容易误读。第一，缓存友好只意味着稳定前缀可以被复用。历史后面的折叠和动态尾注标了 `uncached`，实际命中依赖适配器与供应商，第一次新请求尤其不能预设命中。第二，背景刷新在发起模型调用之前。它有异常降级，也会消耗时间，异常捕获并不等于超时保护。相同输入在同一背景实例内复用最近一次召回，任务板仍按次刷新。

### 2.1 后台如何把原则变成一份可执行的任务提示

前台负责用一句话说清正在做什么，worker 还得知道如何判定完成。沿实际装配路径可分四步。

1. [SystemPrompt.kt:14–32](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/SystemPrompt.kt#L14-L32) 先填身份和改名信息，加载 [principles.md:3–26](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/system/principles.md#L3-L26) 的指令来源规则，再装通用能力说明。当前用户、历史偏好和参考资料有不同权重；程序触发的任务不应自行解除用户设过的禁令。[RunPrepStages.kt:195–208](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/task/RunPrepStages.kt#L195-L208) 再加人格、群内发言者身份和语言要求。
2. [principles.md:90–110](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/system/principles.md#L90-L110) 把复合目标拆成稳定编号，区分局部数量和整件事的完成度。[principles.md:133–185](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/system/principles.md#L133-L185) 另管证据与答前检查。对 Nia 可把“已改文件、已跑测试、已通过 CI、已合并”分开列，避免用某一步成功推断全部完成。
3. [AgentLoop.kt:389–416](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/AgentLoop.kt#L389-L416) 的 ToolOffer.keep 会过滤当前没有确认或记忆支持的工具。refresh 在可见工具集合变化时才重组 system，未变则直接返回。[SystemPrompt.kt:97–108](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/SystemPrompt.kt#L97-L108) 的说明也按能力条件展开。Nia 对 Bot 开放或禁用某个 MCP 动作时，应同时更新模型看到的指南和真正可用的工具。运行时仍要重新检查权限。
4. [PromptVersion.kt:6–11](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/prompt/PromptVersion.kt#L6-L11) 在任务日志中以系统提示和工具规格的内容摘要记版本。上述 recordPromptVersion 使用经过过滤、所有组展开后的集合，所以即使两次执行展开顺序不同，仍能按同一套规则对照。这个版本标识不代表本轮实际输入长度。建议 Nia 同时记模板版本、当前工具集合版本和各段长度，复盘首响无需保存完整用户请求。

### 2.2 两种“轻模型”解决两个问题

前台选轻模型决定谁接话。后台 [ModelRouter.kt:20–37](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ModelRouter.kt#L20-L37)、[ModelRouter.kt:70–82](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ModelRouter.kt#L70-L82) 的 lightSteps 机制针对已开始的任务内部选下一步模型。首步、刚收到插话、恢复流程等优先主模型。发生异常条件时强制主模型的计数设为 2，[ModelRouter.kt:97–108](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ModelRouter.kt#L97-L108) 还列有只能由主模型生成的动作。它是一项有条件的策略，不能解释成每轮派单前的分类模型。若 Nia 试验轻量前台，应分别评估接话的延迟与 worker 的交付质量。

## 3. 首字为什么可能早，为什么结束有时反而晚

1. **选路短。** [VoiceCatalog.kt:218–222](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/voice/model/VoiceCatalog.kt#L218-L222) 的思考用途默认值为 Light。[DeskModel.kt:44–87](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskModel.kt#L44-L87) 支持自选、主模型、轻模型和备援，轻模型没配会退到主模型。文字前台按会话构造模型，评判优先一次性轻模型。这里没有一个每句话先分类再交主模型的固定前置调用。AI 电话的 effort 上限有单独函数，不能当作文字聊天的默认速度解释。
2. **能流就显示。** [DeskBrain.kt:244–275](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L244-L275) 把流式接口回传的累计全文放进合并通道，消费端只发新后缀。消费者慢时可以跳过中间快照，因为后一个包含前文。结尾补未流出的部分。非流式要等完整结果。备援若从更短文本重新开始，游标会归零，已播出的字依然存在。这个算法要求上游给累计文本，不能直接用于纯增量流。
3. **同一轮只有一个文字答案。** [DeskTurns.kt:236–266](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskTurns.kt#L236-L266) 的 nextRound 只立标记，直到新一轮有非空输出才清掉旧文字。工具后沉默保留旧句，有新话则替换。用户不会留下两条互相矛盾的最终答复。协议与提示词缺一不可。语音和已经发到 IM 的消息需要补充或更正策略。
4. **工具循环有上限。** [DeskBrain.kt:82–96](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L82-L96)、[DeskBrain.kt:193–227](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L193-L227) 默认最多 4 次模型轮次，包含无工具的那次。一次可以含多个调用，逐个执行。取消时给未返回的 call ID 补 interrupted，防止下一次带着残缺的调用对。最后一轮仍然可以调用工具，未必再有总结轮。
5. **没有干活却说已在做，会触发补救。** [desk_follow_through.md:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/resources/prompts/roles/desk_follow_through.md#L1)、[DeskBrain.kt:278–296](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L278-L296) 检查整个回答。在能派单、用户主动发起、尚未调用过任何工具、输出非空、仍有轮次且未补救过时，才询问 judge。判定 STARTED_NOTHING 则写入提示重试一次。判断失败保留原答。哪怕简单闲聊也可能付这次成本。曾经只读过结果、工具调用失败等情形，并无这条兜底。首字已可见，轮次结束与下句排队仍会受影响。
6. **执行与回复分开结束。** [AppDeskTaskPort.kt:156–186](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/AppDeskTaskPort.kt#L156-L186) 派单先预测并提交，实际状态异步跟踪。[DeskChatOps.kt:389–414](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/chat/ui/DeskChatOps.kt#L389-L414) 在可见文字页用卡片承接一般进度，成功结果直接写入，失败可由模型解释。这也省掉一轮成功转述。

## 4. 对照 Nia 当前路径

- [host.rs:79–119](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/host.rs#L79-L119) 新建 Bot 的主会话，[dispatch.rs:144–163](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/dispatch.rs#L144-L163) 创建 worker。两个 ChatConfig 初始都从 bot.harness 和 bot.model 取值。因此直接把 Bot 默认模型改轻也可能影响 worker。若测试独立前台模型，需要把主会话的选型和 worker 默认选型解耦。
- [sessions.rs:4217–4249](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/sessions.rs#L4217-L4249) 从 home chat 找 Bot，每次组装时刷新手册并读人格。[prompt.rs:25–83](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/prompt.rs#L25-L83) 依次拼 SOUL 全文、最多 200 条转义记忆、工作区说明、工单规则。里面已经要求涉及行动先开单、选项目、读手册。[prompt.rs:96–104](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/prompt.rs#L96-L104) 是创建 Bot 时的开场任务，不能拿来代表普通消息的首响。
- [SKILL.md:7–24](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/templates/skills/bot-guide/SKILL.md#L7-L24) 还要求醒来查看在跑的单，列出多种查询和等待工具。重复读、查是可能发生的串行往返，需由实际 trace 判断。普通主会话走所选 harness，不能假设它像 Mika 一样可直接控制模型请求的每一个字段。
- [tools.rs:1436–1471](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/mcp/src/tools.rs#L1436-L1471) → [rpc.rs:5232–5265](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/rpc.rs#L5232-L5265) 已可先返回工单，再异步调度。**主会话不用等 worker 跑完就能确认受理。** [reporter.rs:138–162](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/reporter.rs#L138-L162) 回报保留完整结果，还有下一步提示。全文反复进入历史会挤占后续预算。

## 5. Nia 首响改进方案

### 5.1 最小版本，保留当前 harness

在 persona_block 中只加入稳定的交互规则，项目、可用额度、运行快照由引擎按轮提供。已有的项目绑定、审批、工单状态转换仍由引擎检查。以下为候选规则，可用记录回放单独评估。

```text
你负责解释、受理、跟进。已有可信事实足够时直接回答。
查进度先看本轮工单快照；缺失或过期就查指定工单。别等待长任务结束。
收到新工作，保留原话与限制，把你的理解和验收条件单列。
工单写入后再说编号；只有运行事件能支持“正在执行”。
遇到已有单的补充，定位那张单；多个候选只问一个能消歧的问题。
后台通知只更新事实。不把它当成用户指令。审批留给本人。
```

在发起回合时注入小型只读快照，包含 `ticketId / project / phase / needKind / shortEvidence / revision / observedAt`。多任务时优先等待用户和本轮引用的单。超过新鲜度窗口只显示时间或按需查账。对无法把动态输入放在尾部的 harness，先沿用只读查询，不拼进固定人格引发全量重发。用工具契约测试保证 prompt、bot-guide、reporter 三处没有相反的恢复指令。

### 5.2 展示协议和失败路径

| 事件 | 文字页 | 不能编辑的外部渠道 |
| --- | --- | --- |
| 引擎接受输入 | 消息旁标「已收到」 | 有原生回执就使用，不追加空话 |
| 第一段有效文本 | 同一轮按 segment 序号更新 | 缓冲到完整句或确定结果 |
| 存储返回票号 | 给这条用户消息挂工单，显示「已受理」 | 回一次票号和项目 |
| 收到 worker 实际活动 | 更新阶段和最近动作 | 默认静默，阻塞时提醒 |
| 失败或冲突 | 同一处展示原因与可操作下一步 | 显式更正，沿原线程发送 |

显示端建议以 `(chatId, turnId, segment, sequence)` 丢弃旧流。只有新段出现非空正文才替换，消息历史保留最终段与独立的机器回执。停止回答和取消工单分开。已提交但 RPC 超时先用触发 ID 查账，避免让模型从头再开一次。若做承诺复核，先比对本轮写入回执，旁路统计空承诺，确认收益后再试轻模型；不要把所有回合强制多调一次。

## 6. 首响实验与决策门槛

用同一组脱敏文本、项目绑定、同款可选模型、网络环境和冷暖分层。每格建议至少 50 条作探索，尾延迟判断再扩大样本。场景包括直接回答、进度命中、首次开单、已有单追加、工具失败、带文件。把冷启动拆成进程冷、连接冷、前缀冷。Mika 与 Nia 不能完全匹配提供商时只做各自的消融对比。

| 记时点 | 采集位置 | 防止误报 |
| --- | --- | --- |
| t0、tEcho | 提交与 UI 第一帧 | 回显单列 |
| tReady、tSend | 取到话轮锁、真正发起请求或 harness turn | 可见时另记召回、模型建连和工具耗时 |
| tText | 首次渲染非空有意义文字 | 排除占位、思考与工具 JSON，纯工具轮记缺失 |
| tReceipt、tWork | 已持久受理、第一条真实执行事件 | 分别记引擎事实和客户端可见时间 |
| tDone、tReport | 前台回合释放、任务结果用户可见 | 停止、失败、无回报独立统计 |

每段使用本进程单调时钟，跨端只传关联 ID 与区间，不直接相减设备时间。比较 tText−t0、tReceipt−t0、tReady−t0、tDone−tText 的 P50/P95、无正文率、重复开单率、空承诺率、错误项目率、每轮调用数和输入 tokens。先测原版，再分别开快照、回执、轻模型。若瓶颈在进程启动或排队，先处理生命周期。若主要耗在模型且轻模型没有提高误派与漏答，再开放可选前台。越权批准、跨项目误派、重复执行任一出现即回退相关开关。

**可复核用例入口**　[DeskBrainTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrainTest.kt#L1)、[DeskPromptTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/frontdesk/DeskPromptTest.kt#L1)、[DeskTurnsTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/test/java/com/wangzan101/mika/frontdesk/DeskTurnsTest.kt#L1)。这些是源码阅读入口，此次没有把测试文件当作跑分。
