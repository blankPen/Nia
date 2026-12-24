# 03　前台记住谈话，后台保住约束，长期记忆能追溯

[调研索引](README.md) · [上一篇 · 派单](02-delegation.md) · [下一篇 · 渠道](04-channels.md) · [可视化对照](show-me-mika.html#memory)

> **决策建议**　先让 Nia 的人格、工单事实和长期偏好各有独立预算。让每次召回能回答“为什么带了这条”。由 harness 控制的模型窗口不要再做一遍全历史压缩，优先控制 Nia 自己放进去的内容。

## 1. Mika 的四类数据分别有多长

| 数据 | 入口与单位 | 默认行为 | 过长时 |
| --- | --- | --- | --- |
| 聊天前台近期历史 | [DeskBrain.kt:82–95](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L82-L95)，消息数 | 默认最多 40 条，工具来回也占消息 | 从最老处去掉，直到首条是真实用户输入 |
| 前台已移出历史 | [DeskBrain.kt:330–379](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L330-L379)、[DeskBrain.kt:454–461](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L454-L461)，字符和估算 tokens | 每条提取文本前 300 字符，优先保留开头 3 轮；总预算 min(3,000, 窗口/8)，窗口未知取 3,000 | 优先丢中间，头部也放不下再削减，极小时可无尾注 |
| 前台长期记忆召回 | [AppDeskMemory.kt:10–46](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/AppDeskMemory.kt#L10-L46)，条目与字符 | 最多 5 条，合计 1,500 字符，默认等 3,000 ms | 第一条超长截断，其余整条取舍，超时无该段 |
| 执行 Agent | [ContextLimits.kt:16–40](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextLimits.kt#L16-L40)，整份请求 tokens | 每个模型保留输出和余量，按实际或估算输入触发压缩 | 裁旧结果、折叠、恢复不可丢数据、必要时缩小后重试 |

**40 条消息不代表 40 轮，也不保证请求永远放得下。** 一条很长的用户消息、工具全文、系统提示、任务板和能力索引都有成本。前台折叠是确定性摘录，可能截掉句尾的“但别发布”。授权和未完限制必须来自可回查原文。后台的压缩策略不能自动套到前台。

### 前台一次请求的形状

```text
稳定层   角色 / 人格 / 能力索引 / 可调用工具定义
近期层   用户、助手、配对的工具调用与结果
尾注 A   早先对话摘录，标为参考，uncached
尾注 B   当前任务板 + 相关记忆 + 可选小应用，uncached
```

[DeskTurns.kt:268–273](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskTurns.kt#L268-L273) 每轮准备时读已存轮次，包含其他入口的写回。[DeskBrain.kt:149–177](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L149-L177) 合并相邻同角色文本，处理开头只有助手结果的情况。[DeskBrain.kt:230–240](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBrain.kt#L230-L240) 从真实用户文本取查询，历史不会不断积累当前任务板。[DeskBackground.kt:27–48](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/frontdesk/DeskBackground.kt#L27-L48) 在同一背景对象里复用最近查询的记忆，任务状态每次刷新。[DeskRegistry.kt:80–85](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/frontdesk/DeskRegistry.kt#L80-L85) 直接取本机 store，并尝试重新加载。语音直连没有逐轮注入位置时有单独的开场背景，见[实时语音](05-voice.md)。

### 上下文还有一层较小的装配预算

先看 [ContextBuilder.kt:28–67](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextBuilder.kt#L28-L67)。每段上下文有 kind、layer、trust 和 pinned。记忆属于用户曾经告诉系统的材料，可能过时；观察来的内容只供参考；前台整理的 desk_note 属于 Mika 自己的说明。pinned 决定折叠时要不要保留，trust 解释文本来源。一个片段可以重要到不能丢，同时没有发号施令的资格。

[ContextBuilder.kt:144–169](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextBuilder.kt#L144-L169) 在历史、记忆、观察、前台说明和触发来源之后，放独立的用户任务消息，再放其余参考材料。其他片段即使为了模型协议采用 User 角色，作者也可以是 Mika，见 [ContextBuilder.kt:261–281](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextBuilder.kt#L261-L281)。例如工单目标“排查失败”的解释可扩充到 brief，用户的“别提交”必须留在原话上。持久化时不要把两者压平成一条来源不明的自然语言。

[ContextBuilder.kt:74–95](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextBuilder.kt#L74-L95) 的开场材料总预算基准 8,000 tokens，任务层 4,000、知识层 5,000，知识正文每份 2,000、最多 3 份，裁后不足 150 tokens 的可裁参考正文可能放弃。层额度共享总额度，不能相加。窗口增大后，全量记忆额度增长的部分会同时加到任务层与总额。[ContextBuilder.kt:239–258](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextBuilder.kt#L239-L258) 按优先级装入，运行时另算，部分任务材料和技能索引即使超额也保留。这里管的是注入材料的取舍，最后还要看下面的整份请求窗口。

## 2. 执行 Agent 怎样决定何时压缩

输出预留来自 [OutputLimit.kt:14–31](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/model/OutputLimit.kt#L14-L31)。当 W 为已知正窗口，Max 为模型声明的正输出上限，忽略手动覆盖、取整按 Kotlin 整数语义，首次计算可写成下式。

```text
R = min(Max 或 32,000, 64,000, floor(W/4))
U = W - R
M = min(13,000, floor(U/4))
F = min(floor(W/2), U)
T = clamp(手动触发值 或 U-M, F, U)
G = max(0, min(floor(U/2), T-M))
```

R 为输出预留，U 为可用输入，M 为回差，F 为触发下限，T 为触发点，G 为压缩目标。W 未知时需单看调用方提供的能力值，不能假定总有 128k。部分可省略输出上限的协议，在模型资料缺失时会让服务端用默认上限，预算预留与实际发送字段需分开看。

| 示例 W | 输出资料 | R | U | M | T | G |
| ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| 32,000 | 未知 | 8,000 | 24,000 | 6,000 | 18,000 | 12,000 |
| 128,000 | 未知 | 32,000 | 96,000 | 13,000 | 83,000 | 48,000 |
| 128,000 | 8,000 | 8,000 | 120,000 | 13,000 | 107,000 | 60,000 |

以中行的模型为例，若固定开销经校准为 9,000，压缩后供**消息**使用的目标约 39,000。触发用的是整份请求大小，不能又从 83,000 扣一次固定成本再和整份输入比较。这是公式示例，和真实用户所选模型无关。

### 一次压缩的执行顺序

1. [ModelCaller.kt:60–66](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ModelCaller.kt#L60-L66) 每个模型维护 compressor，传入触发配置、轮次设置和 maxOutput。[ContextCompressor.kt:66–108](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextCompressor.kt#L66-L108) 用供应商返回的输入用量校准估算。压缩以完整历史为依据，缓存覆盖的前缀和发送视图，后续追加增量；历史被改写则视图失效。
2. 超出 T 或已有视图失效触发。压过后用上次大小加 M 提高下次触发点，不能越过 U。还可配置按工具往返轮数折叠，默认 keepRecent 为 12，foldEvery 可空。两种触发要分开统计。
3. [ContextCompressor.kt:143–165](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextCompressor.kt#L143-L165) 先剪旧大结果，再折叠较早记录。更激进的级别逐步缩小保留范围到 6、1，仍超可用窗口再缩超大项。[HistoryPruner.kt:30–58](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/HistoryPruner.kt#L30-L58)、[HistoryPruner.kt:77–110](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/HistoryPruner.kt#L77-L110) 对可重读内容、旧图、大结果分型处理，保留回读线索。目标是尽量压到 G，不能保证所有输入都可压到 G。
4. [ContextRecovery.kt:8–37](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ContextRecovery.kt#L8-L37) 在发送前按出现次数核对真实用户话语和固定规则。忽略可变运行状态，把丢失消息放回原来位置附近，跳过工具结果以免拆散调用对。重复两次“不要提交”也按两次计数。此步骤可能重新增加请求大小。
5. [ModelCaller.kt:337–354](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ModelCaller.kt#L337-L354)、[ModelCaller.kt:386–403](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/ModelCaller.kt#L386-L403)、[CompactionPolicy.kt:10–22](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/CompactionPolicy.kt#L10-L22) 服务端真报超长时进入更强压缩。一次调用仅在新视图更小且还没重试时重发一次。避免同一超大请求无限循环。

**值得借鉴的巧思**　把压缩看作可重建的发送视图，持久历史仍能定位证据。稀缺的是模型这一次能读多少。把当前状态放在每轮可替换的区域，把限制条件绑定原文，分别处理两类变化。

## 3. 长期记忆的读写路径

### 3.1 任务开场的注入策略和前台不同

[AgentLoopPrep.kt:60–75](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/agent/AgentLoopPrep.kt#L60-L75) 明确选 Mode.Auto，尽管 [MemoryContext.kt:20–95](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryContext.kt#L20-L95) 的 build 参数默认是 Relevant。先筛 active，若完整渲染可放入 `clamp(W/16, 4,000, 32,000)`，就按置顶、更新时间等稳定顺序全给。128,000 窗口对应 8,000 tokens。这条 Auto 成功路径连做法都完整保留，见 [MemoryContext.kt:112–124](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryContext.kt#L112-L124)。超过预算才退回检索。

检索由目标和上一条用户文本组成。优先最多 5 置顶，再最多 8 相关，相关最低分 0.5，做法合计最多 3，整块最多 800 tokens，超长从末尾减。事实与做法有不同提示，推断有来源标记，输出带实际使用 ID。不要把这些值和前台的 5 条、1,500 字符混为一谈。

[MemoryIndex.kt:12–43](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryIndex.kt#L12-L43)、[MemoryIndex.kt:54–122](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryIndex.kt#L54-L122) 是本地词项索引。汉字支持相邻双字和可选单字，关键词提高词频，BM25 风格评分结合文档频率和长度。自动召回有相关性门槛，单个泛词通常不够。主动查找 lookup 还照顾字面包含。长处是可解释、可离线，代价是同义改写容易漏召。项目别名、命令和路径很适合先用这种方案。

### 3.2 谁能写，写完如何撤回

```mermaid
flowchart LR
  A[用户原话] --> B[显式保存或修改]
  A --> C[任务后学习]
  C --> D{来源允许且能引用原话}
  D -->|通过| E[候选操作]
  D -->|未通过| F[跳过]
  B --> G[MemoryStore]
  E --> G
  G --> H[原子写文件]
  H --> I[发布条目和变更提示]
  J[运行事件] --> K[独立的任务摘要]
```

- [MemoryTools.kt:120–148](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/general/MemoryTools.kt#L120-L148) 有显式工具路径，用户说过的与推断做不同标记。[RunTeardown.kt:132–187](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/task/RunTeardown.kt#L132-L187) 在结果通知之后记任务摘要、进入学习和提示写回，配置为前台有活时让路。[RunLearning.kt:114–134](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/task/RunLearning.kt#L114-L134) 自动提取要求 UI 来源、成功结束、打开自动记忆、存在可引用原话等，还排除读过网页或通知等情形。网页文字或第三方消息不应轻易变成用户长期偏好。
- [MemoryExtractor.kt:48–91](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryExtractor.kt#L48-L91)、[MemoryExtractor.kt:105–115](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryExtractor.kt#L105-L115) 最多 10 个相关项、5 个操作。新增和更新核对引用及具体事实，更新挡一次性指令，删除需要对应措辞。模型生成修改提案，代码再查证。
- [MemoryStore.kt:68–125](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryStore.kt#L68-L125)、[MemoryStore.kt:170–198](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/MemoryStore.kt#L170-L198) 单项内容最多 200 字符、关键词 8 个，保留最近 50 个撤销记录。拒绝未成功读库时覆盖旧数据，先保存再更新内存状态。显式要求记住有跳过敏感筛选的分支。这一点不建议移植到可读代码、命令和渠道记录的 Bot。
- [MemoryRuntime.kt:86–110](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/memory/MemoryRuntime.kt#L86-L110)、[EncryptedMemoryFile.kt:17–25](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/memory/EncryptedMemoryFile.kt#L17-L25) 与 [PlainData.kt:12–57](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/app/src/main/java/com/wangzan101/mika/backup/PlainData.kt#L12-L57) 需一起读。当前装配走 PlainData.codec，写入是明文副本，兼容旧格式。`memory/memory.bin` 存条目，`memory/profile.bin` 存画像，`task_memory/task_memory.bin` 存任务摘要。文件名与类名不足以推断保护方式，API 密钥属于另一类数据。
- [ProfileStore.kt:23–68](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/ProfileStore.kt#L23-L68) 维护单独的画像项，[TaskMemoryRecorder.kt:13–59](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/main/kotlin/com/wangzan101/mika/core/learn/memory/TaskMemoryRecorder.kt#L13-L59) 由事件提炼任务记录。它们各有写入来源。不能因为都由 MemoryRuntime 管理，就认为所有聊天会自动带上所有画像和历史任务。

## 4. Nia 现在的边界和具体风险

1. [files.rs:339–382](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/files.rs#L339-L382)、[files.rs:430–460](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/files.rs#L430-L460) 提供可编辑的 MEMORY.md 索引与主题文件。[prompt.rs:25–57](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/prompt.rs#L25-L57) 普通轮取解析后的前 200 项并转义，标成 data-only。行数并不能限制长文本的 token 开销。SOUL 是独立的行为说明，不能把候选记忆提高到这一层。
2. [session.luau:80–101](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/apps/zgx/ui/screens/chat/session.luau#L80-L101) 桌面端按占比或已用量除窗口计算提示，默认 80%，可忽略。[rpc.rs:5494–5510](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/rpc.rs#L5494-L5510) 才是显式换主会话的调用点。[rotate.rs:41–91](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/rotate.rs#L41-L91)、[rotate.rs:233–268](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/rotate.rs#L233-L268) 把人格、原始文件前 200 行、未结工单送入新会话，先切 owner 再归档旧会话。这里是交接提示和用户动作，不能把 80% 当作所有 harness 自动压缩的阈值。
3. 普通注入和交接的数据边界不同。交接读原始行，可能带上未解析内容，且新会话后续照常注入人格。建议复用同一个限长、转义、标记来源的渲染器，交接只带必要差异和未结事项。
4. [watcher.rs:62–117](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/watcher.rs#L62-L117)、[memory.rs:9–34](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/memory.rs#L9-L34) 把 Exec 调用与工具结果按 ID 配对，非错误且退出码为零或缺省即可记入 checks，并没有限定必须是测试命令。再取最多 8 项 checks 做验证命令候选，拼接内容后按 Rust 字符串字节长度限制 500，构造值 confidence=0.92、sensitive=false。[memory.rs:26–43](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/bot/src/memory.rs#L26-L43) 的自动条件是非敏感且至少 0.9。**固定置信度不能证明命令可长期复用。** 命令可能含临时目录、一次性参数或不宜反复注入的文本，建议先做来源、脱敏和适用范围检查。此处是静态风险辨识，未检查任何用户私有记忆。
5. [memory.rs:36–61](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/src/bot/memory.rs#L36-L61) 接受时重读候选，对照所属 Bot 和 Pending 状态，写文件、改状态、附加历史。文件和账本分步更新，崩溃恢复需要对账。Bot 也能直接写工作区，候选审核只约束经过这一流程的条目。

## 5. 建议方案和验证

**分三步落地。** 第一步复用现有 Markdown 真源和候选表，建立可随时从文件重建的本地索引。键含 bot、项目、来源文件和内容版本。手改、归档、撤回、换项目即失效。把“曾在 A 项目通过”与“所有项目都适用”分开。访问者和渠道受众过滤要早于召回，禁止用召回文本决定权限。

第二步给主会话动态背景独立预算。试验起点可用 1,200 tokens 记忆、800 tokens 工单板、至多 6 条事实；这是 Nia 的建议值。先过滤范围和状态，再按用户明确偏好、项目匹配、关键词、时效排序。固定人格的大小单独展示。命令、路径和句尾否定词不截半条，放不下保留标题和可读引用。若召回慢则略过该段，保留按需读取。输出诊断仅记条目 ID、版本、命中原因和成本，不落整段隐私。

第三步交接携带未完目标、禁止事项原文、最后的问题与有效 requestId、活跃 attempt、证据引用。目标丢失时允许用户点回旧会话。交接准备后若工单变更，用账本新状态覆盖快照。对必须保留的限制放不下时停止自动压缩，转为明确交接。回退可以停用索引与动态注入，Markdown 和工单仍能读取。

| 验收回放 | 断言 |
| --- | --- |
| 先说“从不推送”，第 150 轮插话“只在这次生成补丁” | 压缩后两条原话均可定位，一次性要求不覆盖长期偏好 |
| 只增长工具输出，换一个小窗口模型 | 切换后重算预算，未拆 call/result 对，拒绝循环重发 |
| 200 条中有一条巨大日志 | 有硬预算，关键禁止事项与等待问题仍在 |
| 项目 A 和 B 同名命令、群聊引用私人内容 | A 的习惯不误注入 B 或群聊，审计可回看命中原因 |
| 候选落盘后进程退出、手工删主题、换脑期间收回报 | 二次恢复不重复，失效条目不再召回，回报能定位 |

回归入口 [ContextCompressorTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/agent/ContextCompressorTest.kt#L1)、[ContextRecoveryTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/agent/ContextRecoveryTest.kt#L1)、[MemoryContextTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/learn/memory/MemoryContextTest.kt#L1)、[MemoryIndexTest.kt:1](https://github.com/wangzan101/Mika/blob/a473c1c4f15150eb7e93d32cbe1d72d40d8d3129/core/src/test/kotlin/com/wangzan101/mika/core/learn/memory/MemoryIndexTest.kt#L1)、[bot_rotate.rs:1](https://github.com/blankPen/Nia/blob/bdab1b465f492c3b76f7a190f646af48c7f979c8/crates/engine/tests/bot_rotate.rs#L1)。对照指标用每轮注入 tokens、检索 P95、人工标注必召回项命中率、错误跨域条数、撤回至停止召回的耗时。
