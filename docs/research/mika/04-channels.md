# 04　多渠道接入，先决定谁能说、谁能看、谁能继续

[调研索引](README.md) · [上一篇 · 记忆](03-context-memory.md) · [下一篇 · 语音](05-voice.md) · [可视化对照](show-me-mika.html#channels)

> **决策建议**　先在 Nia 飞书跑通来源、受众、问题和投递凭据，再加第二个适配器。Mika 最有用的部分是把联系人、逻辑会话、单次回帖目标和投递状态分别建模。Nia 可以保留主会话规划与持久工单。

## 1. 两种消息进来的路

```mermaid
flowchart TB
  subgraph Mika
    L[本机普通文字] --> D[DeskLine / LlmBrain]
    D -->|需要行动| P[AppDeskTaskPort]
    P --> T[任务服务]
    IM[四种远程消息] --> I[专属连接与 ChannelInbox]
    I --> G[ChannelGateway]
    G -->|普通新消息| T
    G -->|指定提问或停止| R[当前运行与等待状态]
    T --> O[Outbox 按 peer 投递]
  end
  subgraph Nia
    W[飞书 Webhook] --> B[解析 / 绑定 / 准入 / 去重]
    B --> H[Bot 主会话]
    B --> A[入站回执]
    H -->|决定开单| K[工单与 worker]
    K --> F[reporter 按绑定扇出]
    F --> Q[持久 Outbox]
    A --> Q
  end
```

[ChannelTaskGateway.kt:18–47](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/ChannelTaskGateway.kt#L18-L47) 的 newTask 直接调用 TaskService.startChannel。不能因为 Mika 本地聊天有前台，就预期所有 IM 先走同一轮轻模型。另一方面 [ExternalDeskEntry.kt:91–115](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/ExternalDeskEntry.kt#L91-L115) 是另一条外部 AI 入口，它会给文字前台传入 via。比较延迟时应分开采样。

## 2. Mika 怎么装配四种渠道

注册表 [MikaApp.kt:142–149](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/MikaApp.kt#L142-L149)、[RemoteChannels.kt:43–72](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/RemoteChannels.kt#L43-L72) 按 id 延迟取运行时，统一启停、查能力。单个启动失败不阻塞其他渠道。[ChannelLinkRuntime.kt:26–54](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/ChannelLinkRuntime.kt#L26-L54)、[ChannelLinkRuntime.kt:180–209](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/ChannelLinkRuntime.kt#L180-L209) 把持续连接、断线重连、凭证失效和用户禁用分开。暂时故障从 1 秒翻倍到最多 30 秒，连上重置；判为凭证作废则停接收、置 NeedsBinding，交给用户重新绑定。

| 渠道 | 专属连接与恢复 | 值得读的实现 |
| --- | --- | --- |
| 微信 | 二维码登录状态与已绑定账号轮询分开，接收时关注账号和输入接收器仍为当前实例 | [WechatRuntime.kt:57–78](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/wechat/WechatRuntime.kt#L57-L78)、[WechatChannel.kt:98–136](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/wechat/WechatChannel.kt#L98-L136)、[WechatChannel.kt:174–183](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/wechat/WechatChannel.kt#L174-L183) |
| Telegram | 初次短探测后长轮询，先遍历本地 pending，再取新 update。offset 和业务消息确认分工 | [TelegramRuntime.kt:73–82](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/telegram/TelegramRuntime.kt#L73-L82)、[TelegramChannel.kt:112–158](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/telegram/TelegramChannel.kt#L112-L158)、[TelegramChannel.kt:163–182](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/telegram/TelegramChannel.kt#L163-L182) |
| Discord | Gateway 持有可续接的状态，重新启动监控重置；连接后回放未处理项 | [DiscordRuntime.kt:83–108](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/discord/DiscordRuntime.kt#L83-L108) |
| Slack | Socket Mode 连接，重连有 catchUp 补读逻辑，网络存活和业务补偿分别处理 | [SlackRuntime.kt:50–58](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/slack/SlackRuntime.kt#L50-L58)、[SlackRuntime.kt:87–113](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/slack/SlackRuntime.kt#L87-L113) |

把平台私有 offset、令牌、续连对象留给适配器，可避免公共消息接口不断新增平台条件。配对辅助 [ChannelPairing.kt:14–55](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/run/ChannelPairing.kt#L14-L55) 区分一般指令与 Telegram 的启动载荷。不要把外部聊天绑定、Nia 多设备配对、模型账号登录当成同一身份。

## 3. 群里两个人同时回答“可以”会怎样

[Channel.kt:6–24](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/run/Channel.kt#L6-L24) 的 ChannelPeer 同时保存平台、发言者、逻辑线程、群和可选单次回复引用。群消息的逻辑线程按群和发言者分开。Slack 消息串时间戳和 Discord 原消息 ID 是回贴提示，长期保存或判断同一方时可以去掉。

| 维度 | 同一群里的甲与乙 | 解决的问题 |
| --- | --- | --- |
| channelId、group | 可以相同 | 找到平台和目标群 |
| peerId | 不同 | 谁发起、谁能回答 |
| threadId | 不同 | 停止、追问和当前任务不互相覆盖 |
| replyReference | 视消息串而定 | 本次回复回哪儿，定时任务不粘旧楼层 |
| askId | 绑定具体等待项 | 上一问的迟到答案不会代替下一问 |

[ChannelGroupPolicy.kt:18–36](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/ChannelGroupPolicy.kt#L18-L36) 默认关群聊，是否接群提及、是否允许其他人、是否允许动用个人能力有从属关系。[ChannelLinkRuntime.kt:49–64](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/ChannelLinkRuntime.kt#L49-L64) 传给网关的 OwnerIdentity 在群里实际是按策略准入，另有 isOwnerSender 区分真正主人。函数名本身不能证明发言者拥有所有权限。逻辑线程隔离解决的是谁能控制任务，公开群内别人仍可能读到发回的文字。

### 从收到一条消息到真正消费

1. [ChannelInbox.kt:45–86](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/ChannelInbox.kt#L45-L86) 判别纯文本、附件和引用是否可处理，决定是否关联当前输入问题。[ChannelInbox.kt:87–104](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/channel/ChannelInbox.kt#L87-L104) 对仅提示情况发 Notice 后确认，普通内容传给 sink。网络层收到消息、平台游标前移、业务已接单是三个不同动作。
2. [ChannelGateway.kt:27–64](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/run/ChannelGateway.kt#L27-L64) 先校验渠道与身份。无明确问题引用的停止命令优先停本线程，避免堵在卡住的任务后。当前确认问题有特定文字同意规则，独立的 Confirm 事件还要检查 askId、kind 和渠道确认能力。这是当前项目的交互约定，不推荐 Nia 用裸数字批准代码执行。
3. 匹配 Input 才走回答。要求严格匹配且问题已失效时，确认消费并忽略；普通新消息可能取消旧提问再起任务。对话型编码助手宜把未回答的问题留在工单上，用户突然问别的事不自动撤销。
4. [TaskRegistry.kt:58–69](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/task/TaskRegistry.kt#L58-L69) 比较消息 ID 和去掉回复引用的来源。[TaskLaunchOps.kt:135–190](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/task/TaskLaunchOps.kt#L135-L190) 在识别重复、登记运行或排队的分支确认。检测范围要看记录的生命周期，不能单据此声称所有重启和平台都能精确去重。

## 4. 最值得抄的状态，发送结果不确定

[MikaApp.kt:267–269](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/MikaApp.kt#L267-L269) 注入 FileOutboxStore，[Outbox.kt:28–69](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/run/Outbox.kt#L28-L69) 负责下面的状态。[ResultDelivery.kt:13–47](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/task/ResultDelivery.kt#L13-L47) 先准备文本和所有支持的图片，各有稳定 ID。相同 ID 不允许偷偷换目标或内容。再依次发，按每个部分的结果合成总状态。

```mermaid
stateDiagram-v2
    [*] --> Pending
    Pending --> Attempting: 发送前记账
    Pending --> Failed: 目标失效
    Attempting --> Delivered: 有成功证据
    Attempting --> Failed: 明确失败
    Attempting --> Uncertain: 结果不明或恢复时再见 Attempting
```

用户看到文字、第二张图断网时，不能整批重发。[RunRecovery.kt:84–121](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/task/RunRecovery.kt#L84-L121) 会查保存的结果与通知。发送中的进程崩溃，恢复看到 Attempting，不能证明远端没收到。把这种状态显式暴露，换取避免重复打扰的能力。代价是需要核对和补发界面。Mika 当前 Outbox 的互斥区覆盖网络请求，Nia 多绑定场景不宜把所有目标串在一把锁后。

## 5. 对照 Nia 飞书实际做到了哪一步

| 检查点 | 代码证据 | 对用户的影响 |
| --- | --- | --- |
| 接线 | [channel.rs:12–40](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/channel.rs#L12-L40)、[channel_host.rs:17–67](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/channel_host.rs#L17-L67)、[lib.rs:448–454](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/lib.rs#L448-L454) | 当前 Bot ChannelKind 只有 Feishu。未配凭据可为空，另有可选 webhook，不能把 relay 或客户端数量算成 Bot IM 适配器 |
| 入口 | [feishu_webhook.rs:58–84](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu_webhook.rs#L58-L84)、[feishu_webhook.rs:96–107](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu_webhook.rs#L96-L107)、[feishu.rs:119–152](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L119-L152) | 环境指定监听与验证，支持固定绑定或按租户、会话查找。常规安装不必打开入口 |
| 准入 | [channel.rs:62–87](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/channel.rs#L62-L87)、[channel.rs:215–230](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/channel.rs#L215-L230)、[store.rs:1614–1621](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/store.rs#L1614-L1621) | 校验会话、租户、启用状态、非空允许名单和模式。Mention 依赖解析结果，[feishu.rs:105–116](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L105-L116) 判断 mentions 存在或特定文本，建议后续用实际 Bot 身份定位 |
| 持久入站 | [feishu.rs:154–170](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L154-L170)、[store.rs:1596–1611](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/store.rs#L1596-L1611) | 已处理事件不再认领，failed 可再认领。需要单独验证 claim 之后进程退出的 received 恢复。加平台前要扩展事件键命名空间 |
| 主会话 | [feishu.rs:173–207](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L173-L207) | 用户和事件 ID、默认项目和分支拼成文字入队。ack 保留原 ReplyTarget。附件解析为引用，这里排进主会话的附件列表为空。初始回执不能证明已开单 |
| 卡片 | [feishu.rs:65–81](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L65-L81)、[feishu.rs:119–129](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L119-L129)、[reporter.rs:95–114](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/reporter.rs#L95-L114) | 卡片值编码成文本。自动绑定查找使用普通 message.chat_id，卡片解析另支持 open_chat_id。应以真实卡片形状覆盖绑定解析和类型化处理，不能只看 parse 测试 |
| 后续通知 | [reporter.rs:81–134](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/reporter.rs#L81-L134) | 依据当前 Bot 的启用绑定和通知偏好扇出。等待类对启用绑定放行，target 的 message_id、thread_id 均为空。当前路径无法据此证明回原楼层或只回发起者 |
| 可靠发送 | [supervisor.rs:63–93](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/supervisor.rs#L63-L93)、[outbox.rs:10–56](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/outbox.rs#L10-L56)、[feishu.rs:314–353](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L314-L353) | 一批最多 32 条，认领 2 分钟，失败计到 5 后终止并尝试提醒主会话。发送有幂等头，成功主要依据 HTTP 状态。平台是否实际去重、回到原串、业务码是否成功要通过集成验证 |

**重要差异**　查到的默认外发点是入站 ack 与工单报告。没有在上述 Bot 路径看到把主会话每条普通自然语言回答自动送回原渠道的完整闭环。也不能仅凭 Chat 能生成回答就认定飞书用户已经收到。

## 6. Nia 渠道改造方案

### 收件契约

引擎给每条输入保存 Envelope。适配器填充平台事实，绑定层解析为能执行的能力；模型只拿最少上下文。建议字段如下。

```text
Origin       platform / tenant / account / binding / conversation / actor
InputKey     Origin + platformEventId + revision
Scope        bot / project / effectiveCapabilities / audience
ReplyRoute   originalMessage / rootThread / platformReplyRef / expiresAt
PendingAsk   ticket / attempt / requestId / audience / revision / expiresAt
Receipt      route / operation / part / deliveryKey / state / remoteMessageId?
```

默认同一逻辑会话可按 `binding + conversation + actor` 隔离，明确协作线程才合并。读工单、发起、补充、回答、审批、收通知分别授权。旧绑定升级先保留明确订阅的项目广播，无法判断来源的私人内容只留主会话。来源与受众要通过工单和回报记录传递，单靠主会话里的文字前缀无法可靠找回。

### 例子与时序

甲在项目群的楼层 X 问“查失败原因”，乙私聊同一 Bot 问“上周的客户是谁”。甲的票号、等待选择、结果沿 X 返回，乙只收到自己的读答。新建工单时把 InputKey 转成稳定 eventId。工具超时用原键查票。回调按当前 binding、actor、requestId、attempt、版本复核，普通输入选项可走现有 answer，审批只提示打开受信任的人机界面。广播要经过独立订阅和裁剪，默认不携带原文、绝对路径、私人记忆。

### 投递和恢复

1. 用事务保存入站内容的最小必要引用与消费进度，区分 received、已关联主会话消息、已开单、已生成外发项。重启扫超时认领，先查已关联的消息或触发，防止再次规划。
2. 入站确认、回答、等待、最终结果按逻辑操作和目标各给一个键，不能只用秒级更新时间区分两次快速变化。出站前重检绑定有效和受众。回原楼失败不能自动扩大到群。
3. 把适配器结果从成功或错误扩展为已交付、可确认未送达、状态未知。已知暂时失败按原退避，凭证失效停发并提示重绑。未知时优先按平台返回 ID 对账；没有可验证回执时展示人工重发选项。用户重发产生带追踪关系的新动作。
4. 保留现有 outbox 认领方式，按目标串行、不同目标有界并发。平台能力缺失时，卡片降级为文字编号，附件不支持则给受控链接或提示回本机。第二个适配器优先选与 webhook 不同的长轮询来检验接口边界。

### 渠道契约验收用例

| 注入事件 | 要观察的事实 |
| --- | --- |
| 同一事件送三次，中间崩溃 | 一条用户输入、同一票号、每个有效目标一份回执 |
| 两个平台出现相同 eventId | 不互相抑制 |
| 甲乙在同群同时被问，旧卡片迟到 | 不能串答或把过期答复当新任务 |
| 原线程失效，另一个群有订阅 | 私人回报不改道 |
| 远端已接收但本地超时，图片只成功一张 | 对账或未知状态；成功部分不会整批重发 |
| 只提问无需开单 | 外部用户能收到实际答案且无票号 |

参考 [ChannelOutboxTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/run/ChannelOutboxTest.kt#L1)、[ChannelGroupPolicyTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/test/java/com/wangzan101/mika/channel/ChannelGroupPolicyTest.kt#L1)、[feishu.rs:216–299](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/feishu.rs#L216-L299)、[store.rs:3413–3449](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/store.rs#L3413-L3449)。先用本地假适配器回放，按来源看重复开单、错投、未知投递、回答关联失败和队列滞留，再启真实账号小范围验证。此次未发送外部消息。
