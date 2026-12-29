# Bot Issue 流程复盘与重构设计：事实流、投影与注意力路由

> 日期：2026-12-29
> **实施以[交付结果方案](2026-12-29-bot-outcome-driven-design.md)为准**；本文保留事故复盘和原始提案。
>
> **评审修订（12-29 晚）**：本文基线是 12-26 的 worktree（落后 `origin/main` 126 个 commit）。`origin/main` 在 12-28 22:32 已落地 `projection.rs` / `binder.rs` / `control_stage`（`5568eb46`），12-29 17:29 已落地 `cda8d861`，17:57 的 `27e17541` 已修本文引为头号证据的 NIA-73 抖动。**R0 的因果表述、§6.3–6.8 的多数新层、§9 的排期已被推翻/降级；改判与 v2 见 `docs/plans/2026-12-29-bot-issue-flow-redesign-review.md`。**
> 范围：`crates/bot`、`crates/engine/src/bot`、Bot 主会话提示词与工具、Channel 投递
> 材料：本机账本 `~/.nia/workspace/bots.sqlite3`、主会话记录（`7d5b111c…` 12-25→12-29、`aa49955c…` 12-15→12-24、`9b4c0a0a…` 12-25）、Bot 工作区 `MEMORY.md` / `memory/history.jsonl`、当前代码
> 结论先行：**问题不在模型不够聪明，也不在于少一个监听层。真正的根因是「状态被人写出来、Bot 看到的是转述、通知直接等价于开一轮对话、规则只活在提示词里」。** 先修这四件事，再谈加层。

---

## 1. 一句话结论

当前 Bot 的心智模型是：**多个观察者各自改写一个五值状态，再把这个状态的文字模板当作消息塞给主会话，让 LLM 每轮重新理解世界**。于是：

- 状态既过时又互相覆盖（抖动、假 waiting、合并了不流转）；
- Bot 只能读到被转述的结论，看不到实时事实（worker 会话、PR 可合性、CI）；
- 每次机械通知都触发一次完整 LLM 回复，真正的判断被噪声稀释；
- 用户的纠正只进 `MEMORY.md`，没有变成可执行、可验证的约束，下次照犯。

重构方向不是加更多状态或更多层，而是把「**事实 → 投影 → 策略 → 注意力 → 对话**」拆开：状态由事实**推导**（单一 reducer 写），异常由策略**自动收敛**（有预算、有幂等），只有真正需要判断与沟通时才唤醒主会话。

---

## 2. 复盘：这 5 天实际发生了什么

### 2.1 量级（账本与主会话实测）

| 指标 | 数值 | 说明 |
| --- | --- | --- |
| Issue 总数 | 75 | 71 done、3 cancelled、1 waiting（NIA-75） |
| 被派发超过一次的 Issue | **20 / 75（27%）** | NIA-33 先后开了 **6 个不同 worker 会话**；NIA-51/53/67/71/73 各 3 次以上派发 |
| 重试过的 Issue（attempt ≥ 1） | 23 / 75 | attempt 分布：0→52，1→13，2→5，3→5 |
| `tickets.status` 写入次数 | 313 条 status 事件 | 写入者：bot 133、worker 57、auto 50、delivery 27、recovery 18、owner 4 |
| 单张 Issue 最多的状态事件 | **NIA-73：29 条**，其中 22 条是 `auto: running→waiting` 连续抖动 | 同一分钟内反复横跳 |
| 当前主会话（12-25→12-29）消息 | 346 条：助手 173、用户主动 93、引擎通知 **80** | **80 条引擎通知 100% 直接换来一条助手回复**，占助手回合的 46% |
| 重复通知 | NIA-71 回报 ×6、NIA-73 ×5、NIA-72 ×4、NIA-67 ×3；`Channel 投递失败` 16 条（progress ×8、waiting ×7） | 每条都触发一次完整回复 |
| 心跳 | `heartbeat_json.enabled=false`，`bot_heartbeat_runs` **0 行** | 心跳层事实上从未运行 |
| `MEMORY.md` | 360 条 bullet，其中 **351 条（97.5%）是自动写入的「项目验证命令通过：<命令>」** | 真正有用的偏好/约束只有 9 条（2.5%），还被埋在噪声里 |
| 占位 PR 链接 | 3 张 Issue 的 result 含 `example/repo/pull/7` | 假证据能通过回填 |

### 2.2 用户纠错清单（12-25→12-29，约 27 / 93 条用户消息是对 Bot 行为本身的纠错）

| 日期 | 用户原话（节选） | Bot 行为 | 归类 |
| --- | --- | --- | --- |
| 12-25 | 「我求你了 不要再推进 Tk33 了……我已经关闭这个任务了」 | 用户已取消，引擎/恢复逻辑仍把它重派成第 6 个 worker | 人定不优先 |
| 12-25 | 「为什么你获取的时间是错的」（05:55:59Z） | 照抄 UTC 时间戳 | 事实呈现 |
| 12-26 | 「为什么这三个任务都完成了，但状态还是进行中？」「不应该是 Need You 吗」 | worker 已交 PR，状态停在 running | 状态失真 |
| 12-26 | 「你怎么获取的 PR 合入状态的？」 | Bot 承认只读工单证据，不查 GitHub | 观测面浅 |
| 12-28 | 「你为什么不回复我？」 | 工具调用失败后直接没有回复 | 失败处理 |
| 12-28 | 「第一 你先定位下为什么刚刚会调用失败 以及会判断重复开单的问题」 | 一条消息两个需求 → 逐字校验失败 → 重试被「重复开单」吞单 | 开单协议脆弱 |
| 12-28 | 「为什么现在创建的 PR 没有 before after 对比」 | 要求只在单张工单里，没进常驻规则也无检查 | 规则无强制力 |
| 12-28 | 「这个是谁给你的限制？」 | Bot 说没权限改 waiting 单状态，实际记忆里写过可以 | 规则冲突/漂移 |
| 12-28 | 「因为你没有权限」→「你可以帮我合并」 | 设计稿写了「不让 Bot 自动合并 PR」，与用户预期不符 | 过时设计假设 |
| 12-28 | 「不对，你现在记录的状态是 running 但实际它的状态已经卡死了」 | Bot 相信恢复记录，不看会话实况 | 信转述不信事实 |
| 12-28 | 「你自己想办法啊 老问我」 | 遇阻第一反应是给选项问用户 | 自主性不足 |
| 12-28 | 「这感觉也是个 bug，明明两个 worker 还在进行中，却显示等你决定」「你看他的实际会话啊，状态实际是在运行的」 | 引擎重启恢复把活跃 worker 误标 `waiting(unblock)` | 恢复逻辑误判 |
| 12-28 | 「你好像每次创建多个 PR 都会出现这种重复单的问题」 | 同轮多 Issue 再判重：NIA-42/43/44、NIA-52、NIA-54 四次 | 同一 bug 反复咬 |
| 12-28 | 重发纯文字 → 回「1」→ 回「开」→ 再单独重发第 3 条原话 | 为了开出 3 张单，用户被迫**重复输入 4 轮** | 系统职责转嫁给用户 |
| 12-28 | 「我不是让你给我说的时候精简，我的意思是让你新开一个任务去优化 Bot 的提示词传递规则」 | Bot 理解成改自己的回复措辞 | 指令理解偏差 |
| 12-29 | 「你为什么不去读一下 NIA-68 的实际会话进展呢，然后根据实际进展判断是否修正状态或汇报我」 | Bot 承认「我光看板了」 | 观测面浅 |
| 12-29 | 「你告诉我 PR 建好了，但明显这个 PR 内容已经冲突了，你也没有主动解决」 | 规则刚在 16:11 记过，17:08 就漏 | 规则不触发 |
| 12-29 | 「为什么我直接发给 Bot 的 ok，会直接被同步到 worker 会话里，这明显是 bug 吧」 | steer 把用户原话当正文发进 worker | 通道串了 |
| 12-29 | 「现在的心跳有什么用啊，没看出来能干啥，配置还过于复杂」 | 心跳从未启用 | 手段空转 |
| 12-29 | 「这种问题以后不用问我你自己执行就好了」 | 同类纠正第三次（12-28「老问我」、tk-33 事件） | 收尾反复请示 |
| 12-29 | 「这个修一下，不过你要检查下最新代码是不是可能已经修复这个问题了」 | 修之前先确认是否重复修 | 重复返工 |

### 2.3 重复执行与返工：一条线串起来看

1. **同一症状催生 4 张修复单，根因没动。** 12-26 NIA-37（PR 待审→waiting）→ 12-28 NIA-42（卡在 waiting 不随合并流转）→ 12-28 NIA-48（手工核对 7 张单）→ 12-29 NIA-75（状态抖动）。NIA-73 在「修完之后」又抖了 22 次。因为每次修的都是「某种情况下把 status 改对」，而不是「status 由事实推导」。
2. **重试 = 新会话 + 重新烧上下文。** tk-33 6 个 worker 会话、NIA-29/31/32 各 3 个，起因多是 `before-delivery: missing changed files` 这类误判（纯合并/纯数据修复的工单本来就不会有代码 diff），以及交付结论缺 PR 链接。用户在 12-25 明确要求「交付检查未通过直接在原会话继续推进，不要新开 worker」→ NIA-32，但重派仍多次发生。
3. **三个 worker 同时编译抢共享 cargo 锁 → 代码写完但「测试跑不成 → 不敢提交 → 没 PR」。** NIA-51/52/53 全部如此，最后由用户手动沟通才开出 PR。worker 把「无法验证」当成「不能交付」，结果留下未提交的 25 个文件改动。
4. **通知重复、错序、互相矛盾。** NIA-68 先来一条「worker 没留结论，要不要重跑」，两分钟后又说「已完成并提交 PR #210」；NIA-70/69/71/72/73/74 都是同结果反复回报。Bot 每次都认真回复一遍「这是同一份结果的重复投递」。
5. **Channel 投递失败 → 失败通知再走同一通道 → 刷屏 16 条**（11:10–14:18），每条都触发一轮完整 LLM 回复，每条都要说「你回一句『去修 Channel 参数缺失』我才能开单」。Bot 在事实上被「没有用户原话不能开单」的规则锁住，只能反复求授权。
6. **规则反复「记了又不生效」。** 12-25 记「取消的工单不再推进」→ 引擎仍重派；12-29 16:11 记「冲突自动解、小改动自动合」→ 16:11 后 NIA-67/72/73 确实会自动合了，但 17:08 NIA-68/71 的 PR 冲突仍只报「等你审核」。同一句话的有效性取决于「这一轮有没有被提醒」，而不是系统里有这条规则。

### 2.4 一个典型案例：NIA-71 / PR #212

1. 17:08 worker 回报完成，Bot 转告「PR #212 已创建，等你审核」。实际 PR 已冲突——`pr.conflict` 事实引擎收到了（`reconcile` 记录了 conflict 事件），但把它编码成 `waiting(review)`，Bot 读到的就是「等审核」。
2. 用户点破：「明显这个 PR 内容已经冲突了，你也没有去主动解决」。
3. Bot steer worker 解冲突；用户回「ok」→ Bot 用「ok」当 request 去 steer → 用户原话「ok」以用户气泡出现在 worker 会话里（NIA-74 的 bug）。
4. worker 回「冲突已解决，可合并」→ 工单回 `waiting(review)` → Bot 又问用户；同一分钟 worker 被唤醒两次都回「等你审核」。
5. 用户 17:52：「这种问题以后不用问我你自己执行就好了」；实际 17:50 收尾流程已把 NIA-73 置 done。

这一个案例里同时出现了：状态字段过载、异常被编码成等待、Bot 看不到 PR 事实、通知无幂等、steer 协议暴露用户原话、收尾请示。

---

## 3. 根因分析

### R0（最大根因）状态是「被写出来的」，不是「推出来的」；而且四种不同性质的信息挤在同一个 `status` 字段里

`tickets.status` 只有 `todo / running / waiting / done / cancelled` 五个值，却要同时表达：

- **生命周期**（活着 / 完成了 / 取消了）；
- **执行态**（排队 / 有 worker 在跑 / worker 结束了）；
- **交付态**（还没 PR / PR 开着可合 / 冲突 / CI 红 / 已合并）；
- **注意力**（是否需要人、需要人做什么）。

于是 `waiting` 成了垃圾桶：`review`（等你审）、`unblock`（引擎重启不敢确认）、`input`（worker 提问）、`before-delivery 失败`、`PR 冲突` 全在里面。用户看到 7 张「待审核」，分不清哪张真要自己动；Bot 也分不清，只能统一复述「等你审核」。

更糟的是有 **6 个写入者**（bot / worker / auto / delivery / recovery / owner）各看局部事实、各写同一行：

- `auto` 看到「worker 交了 PR」就把 `running→waiting`，连写 22 次；
- `recovery` 一重启就假设「worker 可能还在跑」→ `running→waiting(unblock)`，哪怕会话其实活着或早已结束；
- Bot 被叫醒后把 `waiting→todo`，调度器 `todo→running`，recovery 又改回 `waiting`——**闭环成了振荡器**（NIA-51/52/53、61/62/63 都是这个循环）；
- 人已经取消（tk-33），恢复逻辑照样把它拉回来重派。

`crates/bot/src/state.rs` 的文档写着「五状态、单向、done 由 Bot 定」，但真实系统里状态被任何观察者随手改写。**状态机本身没写错，错在把它当成了可被多人赋值的存储字段。**

### R1 Bot 的观测面是「别人转录的结论」，不是「可重查的事实」；异常又被过早编码成「等人」

- Bot 默认只读看板（`frontdesk.rs` 的任务板，摘要截断 600 字符）和工单 events。它自己说得很清楚：「我只能看到已被某个事件记录到工单上的那部分」。
- 用户两次点破「为什么不去读实际会话」「为什么只看浅层状态」——Bot 有 `get_chat/read_chat`，也有 `bot_ticket_get` 的 `delivery`（NIA-73 后加的），但**没有默认动作**，也没有提示词强制。因为看板被呈现为「真相」，模型自然信它。
- 更关键的是：**引擎知道异常**（冲突、CI 红、worker 卡住、PR merged 却状态没动），但它把异常处理成「改写状态为 waiting / todo」，而不是「产生一条异常事实并决定动作」。所以 Bot 收到的不是「PR #212 conflicting」，而是「PR 已创建，等待审核合入」——信息在进入 Bot 之前就被洗掉了。

**推论：让 Bot 多调几个查询工具治不了本病。** 它必须读到的视图本身就要带实时事实与新鲜度；异常必须由引擎推到它面前，而不是藏在状态文字里等模型猜。

### R2 「通知」等价于「开一轮 LLM 对话」——没有注意力路由

- 主会话是 LLM：每条到达的消息都会开一个完整回合（冷启动、工具往返、生成）。实测 80 条引擎通知 80 条触发回复，占助手回合 46%。
- 通知没有幂等、没有 episode 概念、没有合并、没有退避、没有熔断：同一张单同一结果回报 6 次，每条 Channel 失败通知还要走同一通道再触发一个回合。
- 通知内容固定模板，不区分「必须人决定」「可自愈」「纯信息」；Bot 对三类都只能回一段话，且没有权限时只能请用户再说一句。
- 后果叠加：对话上下文被通知刷满 → 换脑更频繁 → 换脑交接的 `MEMORY.md` 前 200 行还全是机器噪声 → Bot 看起来越来越笨、越来越贵。**「不够聪明」很大一部分是注意力被机制噪声吃掉了。**

### R3 规则只活在提示词与记忆里：没有可执行策略，也没有纠错闭环

- 「冲突自动解、小改动自动合、取消的单不推进、交付失败回原会话」这些都被用户明确纠正过，但它们只变成 `MEMORY.md` 里的一行中文，或者被写进某次 prompt。
  - `MEMORY.md` 360 条里 351 条是自动写入的「项目验证命令通过：…」（来源 `bot-memory` / `ticket:NIA-xx`），**有效规则只占 2.5%**；而换脑/看板只截取前 200 行。
  - 规则没有执行点：引擎的 recovery、reconcile、dispatcher 根本不读它；提示词里的规则也没有回归用例，模型在长上下文里随时会漏。
- 纠错后的动作是「开一张工单去改代码」，而不是「改一条策略」；用户说「以后这类不用问我」，这只该改配置，不该开单。
- 旧设计稿（`docs/plans/2026-12-21-bot-orchestration-design.md` §1.2）写死「不让 Bot 自动合并 PR」——后来用户口径变了，但代码/文档没有跟着变，Bot 只能先答「我没有权限」再被纠正。**设计假设与用户授权需要成为显式配置，而不是散落在文档和记忆里的意见。**

### R4 协议把「系统该负责的事」转嫁给了模型和用户

| 协议 | 实际做法 | 为什么脆弱 | 代价 |
| --- | --- | --- | --- |
| 开单/steer 的原话校验 | 要求模型把用户原话**逐字**填进 `request`，引擎再比对 | 带附件标记、换行、长文本时模型复述必错；短回复（「ok」「开」）又被当成 request | NIA-43/51/52/53/54：丢单、复用错单、用户被迫重发 4 轮；「ok」泄漏进 worker（NIA-74） |
| 同轮防重 | 用「同来源+同项目+同题面」粗判 + 同一 event_id | 一条消息多个需求、同一轮多次开单都撞车 | 12-28 一天咬了 4 次 |
| 交付门禁 | `before-delivery` 一律要求 `changedFiles` 非空 | 合并 PR、同步状态、调研类任务天然无代码 diff | NIA-41/48/29/31/32/tk-33 反复失败重试、换新会话 |
| PR 证据 | 从分支引用/回执文本里取 PR 号，不校验 | 占位链接 `example/repo/pull/7` 能进 result；NIA-45 和 NIA-48 都指向 #179 | 状态与链接错乱 |
| 无授权自动动作 | 全靠「这轮有没有用户原话」的门禁 | 用户不在场时 Bot 什么都不能做，只能刷屏求授权 | 16 条 Channel 失败通知循环 |

这些不是零散 bug，**同一种设计取向：让模型负责 provenance（出处），让用户负责系统状态的一致性**。方向应该反过来：引擎给每轮消息发 `turnId` + 原子项编号，工具只引用 `turnId#item`，原文由引擎解析；任务类型（code/ops/merge/research）在开单时确定，门禁按类型启用。

### R5（次要但真实）执行资源竞争与 worker 交付契约

- 三个 worker 同时在同一 workspace 上抢 cargo 锁，测试跑不了 → 不提交 → 无 PR（NIA-51/52/53；NIA-54 在修）。
- worker 契约缺「受阻也要留资产」：验证被环境阻塞时至少应 commit + 开 draft PR + 报清卡点，而不是把 25 个文件的改动留在 worktree 里。
- 结论证据不足：回执只写「PR 已创建」，没有 mergeable/CI/变更说明（NIA-74、NIA-68 的 130+ 文件异常）。

---

## 4. 评审你提出的四个判断与分层方案

> 原则：先分清**症状**（用户感受到的）、**手段**（想加的东西）、**目标**（真正要的结果）。你描述的四个问题里，2 是准确的观察但归因错位；3 方向对但结论不是「换状态机」；1、4 是症状与手段。

| 你的判断 | 性质 | 评估 | 真正的目标 |
| --- | --- | --- | --- |
| 1. 回复快但不够聪明；worker 异常、PR 冲突不会自动处理 | **症状** | 准确，但「聪明」不是模型能力问题。证据：12-29 16:11 用户一句「冲突自动解、小改动自动合」后，Bot 立刻连续自动合并了 NIA-67/72/73/71——**能力早就在，缺的是常驻策略 + 事实 + 触发**。另外异常被编码成 waiting，Bot 根本「看不到」异常 | 有明确的自主权与升级策略：可自愈的自动做（有预算），需要判断的才升级；默认动作不依赖这一轮被提醒 |
| 2. 主会话观测太浅，只查工单状态就当真；状态可能不实时 | **观察准确，归因错位** | 不是「Bot 该多调几个查询接口」——把深查写成提示词，模型在长上下文和速度压力下照样会省。真正的问题是系统给了它一个二手结论并把它当真相；而且只有一个「权威来源」，就是那个会过期的 status | 唯一事实源：投影必须由事实推导、带 `verifiedAt` 与 `stale`；存储状态与事实不一致时由引擎自动校正，而不是等人或模型发现。深查工具只在异常时按需调用 |
| 3. 状态流转不实时、依赖状态流转循环；状态机要不要重设计 | **手段** | 结论「要重设计」对，但重设计的对象不是迁移图，而是**状态的来源与写入者**：五值拆成生命周期/执行/交付/注意力四个维度；只有 reducer 写；所有外部系统（会话、git、GitHub、人）变化实时进事实流。保留一个可重入的收敛循环（reconcile），但它是幂等的「向事实收敛」，不是多写者来回改状态 | 状态 = 事实的函数，单一写入者，事件驱动 + 定时兜底，秒级收敛、无振荡 |
| 4. 缺少主动事件感知（用户点合并、打断 worker、发消息、手动调状态、GitHub 事件） | **方向对，手段要改** | 很多事件**已经存在**（conflict 事实、pr 变更、owner 手动 SetTicketStatus、worker 中断、Channel 入站），只是流向「改状态 + 模板通知」而非决策层；缺的是 GitHub 侧 PR 事实的主动拉取/推送和统一归一化。另外「监听层周知主会话让 Bot 主动找用户」不应是主链路：每条都唤醒 LLM 会复制当前的刷屏问题 | 一个统一的事实接入层（内部事件 + UI 人操作 + GitHub/PR 轮询或 webhook + Channel 入站），归一化成不可变事实；由策略/路由决定动作与是否打扰，LLM 只被叫来处理需要判断和沟通的事 |

### 对你提出的分层方案：保留什么、改什么、补什么

| 你的层 | 评审 | 建议 |
| --- | --- | --- |
| **主会话**（每渠道一个独立会话） | 对话层该有；NIA-63 的飞书渠道重构方向对。但「每个渠道各自一个会话」只能是**交互线程独立**，Issue 真相、记忆、策略必须共用同一份 | 保留为「会话线程」；会话不拥有状态，只读同一 `IssueView` + 事实。渠道 = 传输与线程绑定，不是独立的脑子 |
| **监听层**（常驻后台，监听后周知主会话，让 Bot 主动找用户沟通） | 拆成两件事更准确：① **事实接入 + 收敛**（确定性、可测、不靠模型）；② **注意力路由**（何时打扰谁）。若监听层只是「周知主会话」，等于把确定性工作又交回 LLM，且免不了重复/刷屏 | 改为：Signal Adapters → Fact Log → Reducer/Reconciler（自动收敛）→ Attention Router（静默 / 看板 / 摘要 / 唤醒主会话）。主会话是**最后手段**，不是总线 |
| **心跳层**（定时任务跑心跳，把结果输入主会话） | 当前证据不支持它是一个独立 LLM 层：`enabled=false`、`bot_heartbeat_runs` 0 行；它能查的（卡住、PR 冲突、队列停滞）都应由事件 + 收敛器覆盖。心跳是「事件驱动缺失」的补丁 | 降级为 **Sweeper + 静默摘要**：固定频率做确定性核验（会话存活探测、PR 轮询、孤儿清理），只有「需要人」或「跨过阈值」才走路由。**先别投资心跳，先做单一事实源**；HEARTBEAT.md 只作为摘要轮给模型看的清单 |
| **其他**（自动学习、记忆管理） | 这是当前**最大缺口**，但你的分层里它排最后。用户纠错之所以反复犯，正是因为「学到了」只等于「MEMORY.md 多一行」 | 上升为**约束层**：Policy（可执行规则，代码/配置）/ Eval（把每次纠错变成复现场景）/ Memory（偏好事实，严格准入）。详见 §8 |
| **（你没想到的）事实层 / 投影层** | 缺失，而这是 R0 的答案 | 新增：不可变事实日志 + 单一 reducer 产出的 `IssueView` |
| **（你没想到的）动作层** | 缺失；「自动做」必须可审计、幂等、有预算 | 新增：命令账本（action key / attempt / deadline / 结果回写为事实） |
| **（你没想到的）注意力层** | 缺失；通知不是消息模板，是稀缺资源分配 | 新增：Attention Router / Inbox / 摘要 |

### 更值得先解决的问题（按影响排序）

1. **单一状态 + 多写者**（R0）——抖动、假 waiting、已合并仍 waiting、取消仍重派都出自这里。
2. **通知即回合**（R2）——46% 的助手回合在处理机器通知；刷屏、贵、慢、污染上下文与记忆。
3. **Bot 只看转述不看事实**（R1）——「不够聪明」的主因；投影带事实与新鲜度 + 异常主动推送即可解决大半。
4. **人的决定不优先、不可逆**（tk-33）——用户说「我求你了」，这是信任问题，必须硬规则。
5. **开单/steer 协议把 provenance 交给模型**（R4）——丢单、重复单、用户重发 4 轮、「ok」泄漏。
6. **交付门禁与证据不按任务类型分、不校验**——重试与返工的直接来源。
7. **纠错不落为约束**（R3）——MEMORY.md 97.5% 是噪声；说了三遍「别老问我」还是会问。

---

## 5. 目标：用户真正想要的底层需求

| 需求 | 可检验的定义 |
| --- | --- |
| **确定性推进** | 每张 Issue 在没人盯着时也收敛到终态（merged / cancelled / 需人决定）。可自愈异常（冲突、CI 红、worker 卡死、状态漂移）默认由系统处理，有重试预算，超限才升级 |
| **所见即真实** | 看板、Bot 的每句话、通知都来自同一 `IssueView`，带 `verifiedAt`；「worker 在跑吗 / PR 能合吗 / CI 过了吗」不需要人再去点开确认 |
| **说了算** | 用户的一次纠正 → 变成可执行的策略或回归场景，下次同样场景系统行为确定改变，不依赖模型记性 |
| **不被打扰** | Bot 只在①需要人决定/授权 ②阶段性的实质结果 ③用户问时说话；重复、可自愈、投递失败不刷屏 |
| **可干预** | 人在 Nia 桌面 / 飞书 / GitHub / worker 会话任何入口介入，立刻成为最高优先级事实并被尊重（取消不可被自动化复活） |

---

## 6. 目标架构：事实流 → 投影 → 策略 → 注意力 → 会话

### 6.1 总览

```text
 人类操作(Nia UI/RPC)   桌面/飞书消息    worker 会话事件    Git/GitHub(轮询/webhook)   时间(定时核验)
          │                  │                │                    │                     │
          └──────────────────┴────────────────┴────────────────────┴─────────────────────┘
                                          ▼
                     ┌────────────────────────────────────────────┐
                     │ Signal Adapters：归一化 + 幂等键 + 来源标记   │
                     └────────────────────────────────────────────┘
                                          ▼  只追加
                        facts（不可变事实日志：actor / observedAt / dedupeKey）
                                          │
              ┌───────────────────────────┼──────────────────────────────┐
              ▼                           ▼                              ▼
   ┌───────────────────┐      ┌────────────────────────┐     ┌─────────────────────┐
   │ Reducer（唯一写者）│      │ Converger（自主策略）    │     │ Attention Router    │
   │ 事实 + 实时探测    │◀────▶│ when 事实/视图 → 有预算  │────▶│ 静默/看板/摘要/唤醒   │
   │ → IssueView       │      │ 的幂等动作；超限升级      │     │ 主会话/渠道推送       │
   │ （revision+diff） │      │ 命令账本 + 结果回写事实   │     │ Inbox（需人决定项）   │
   └───────────────────┘      └────────────────────────┘     └──────────┬──────────┘
              ▲                                                            │ 只在需要时
              │  读写同一视图                                                ▼
   ┌──────────┴───────────┐                                  ┌──────────────────────┐
   │ 桌面 UI / 看板 / 收件箱 │                                  │ 主会话（LLM，每渠道一个   │
   └──────────────────────┘                                  │ 对话线程；共享视图/记忆） │
                                                             │ 工具：读事实、提交命令     │
                                                             └──────────────────────┘
```

要点：

- **事实只追加、不改写**；投影是函数；策略是规则；动作是命令（幂等、有预算、结果又是事实）。
- 只有 **Reducer** 写 `IssueView`。Bot、worker、recovery、auto、delivery 都退役为事实生产者或命令提交者。
- 收敛循环是**幂等**的（给定事实集输出确定视图），事件驱动为主、定时核验兜底；不会再出现「你改过去我改回来」。

### 6.2 事实（Fact）模型

```text
Fact {
  id            // 幂等键：source:subject:kind:version，如 github:pr#212:mergeable:sha…
  subject       // issue:NIA-71 / pr:212 / session:ef2f88b6 / bot:nia
  kind          // 见下表
  actor         // human | worker | github | engine | bot | scheduler
  observed_at   // 事实发生/观测时间（不是入库时间）
  payload       // 结构化数据
  turn_id?      // 来自哪条用户消息（用于原话解析，不再让模型复述）
  episode?      // 同一「待处理状态」的标识，用于通知去重
}
```

| 来源 | 事实（示例） |
| --- | --- |
| worker 会话 | `session.turn_started` / `session.turn_ended(reported|blocked|errored)` / `session.awaiting_input` / `session.heartbeat`（最近活动）/ `session.interrupted(by)` |
| worker 交付 | `result.reported(summary, changedFiles, pr)` / `before_delivery.failed(reason, taskKind)` |
| Git / GitHub | `branch.pushed(sha)` / `pr.opened(number, url, headSha)` / `pr.mergeable(MERGEABLE|CONFLICTING)` / `pr.checks(passed|failed[names])` / `pr.review(changes_requested, comments)` / `pr.merged(sha, by)` / `pr.closed(not merged)`；`issue.opened` / `issue.closed`（外部来源） |
| 人类操作 | `human.message(text, channel, turnId)` / `human.ticket_closed` / `human.ticket_reopened` / `human.ticket_status_set` / `human.steer(workerChat, text)` / `human.interrupted(chat)` / `human.merged(pr, by)` / `human.answered(issue)` / `human.delete/archive` |
| 引擎 | `engine.restarted` / `session.liveness(alive|ended|unknown)` / `lease.expired` / `dispatch.failed(reason)` |
| 策略动作 | `action.requested(key, kind, args)` / `action.completed(key, result)` / `action.failed(key, reason)` |
| 定时核验 | `verify.pr_status(pr, mergeable, ci, review)` / `verify.session(session, alive, lastActivityAt)` |

**人定优先（hard）**：任何 `actor=human` 的终态决定（取消、关闭、合并、手动改状态、删除）写入后，自动策略与恢复逻辑不得覆盖；只有新的 `human.reopen` 才能解除。tk-33 类事故在事实层就不可能出现。

**时间即事实的一部分**：投影对每个维度记录 `observedAt` 与来源；超过新鲜度阈值（PR 30s、会话 15s）标记 `stale`，并触发核查，而不是继续假装有效。

### 6.3 `IssueView`：用四个维度取代单一 `status`

```text
IssueView {
  id, title, project, branch, worktree, workerChatId
  lifecycle:  open | completed | cancelled | archived
  execution:  queued                         // 等待派发
            | working(workerChatId, lastActivityAt)
            | reported(at)                    // worker 交了结果
            | stalled(since, reason)          // 会话静默/死掉/等待输入未答
            | failed(reason, attempts)
  delivery:   none
            | branch(branch, sha)
            | pr(open: {number, url, mergeable, ci, review})   // 实时字段
            | merged(sha, by, at)
            | closed_unmerged
  attention:  null
            | { kind: decision | permission | review | stuck | input,
                question, options?, since, episode }   // 只有这一项才意味着「要人」
  evidence:   { pullRequest?, mergedSha?, ciPassed?, changedFiles? }  // 必须来自真实 PR API
  revision, derivedFrom[], verifiedAt
}
```

- 原来的 `todo/running/waiting/done/cancelled` 变成由四维计算出的展示标签：
  - `execution=queued` → 排队；
  - `working` → 进行中；
  - `attention≠null` → **需要你**（且说明要你做什么）；
  - `delivery=pr(mergeable, ci pass)` 且策略要求人审 → 需要你（审核）；
  - `delivery=merged` 且 lifecycle=open → 系统自动收尾（不再出现「已合并仍 waiting」）；
  - `reported` 但 PR 冲突 → 不是「等你审」，而是 `delivery=pr(conflicting)` + 自动解冲突动作或超限后的 `attention=stuck`。
- **漂移自检**：reducer 每次计算都与持久化快照比较；不一致 → `projection.drift_repaired(from,to,derivedFrom)` 事件。NIA-73 的 29 次事件会变成 0 次——因为只有一个写者，且下一次计算是幂等的。
- **UI 与 Bot 读同一视图**：看板直接显示 `execution` / `delivery` / `attention` 与 `verifiedAt`（如「PR #212 冲突 · 10 秒前核验」）。

### 6.4 Converger：自主策略（异常 → 动作 → 验证 → 升级）

规则 = `when <条件> then <动作>`，带守卫：`human-override`、`attempt budget`、`cooldown`、`idempotency key`。动作统一进命令账本，完成后以事实回写。

| # | 触发事实 | 自动动作 | 预算 / 保护 | 超限后 |
| --- | --- | --- | --- | --- |
| C1 | `pr.merged` 且 issue open | 写 evidence + `lifecycle=completed`（收尾不再问） | 幂等（sha） | — |
| C2 | `pr.mergeable=CONFLICTING` | 在原 worker 会话 steer：「合并 origin/main 解冲突，跑受影响检查，推回」；`attention` 暂不设 | 每 episode ≤2 次，冷却 5min；**不新开会话** | `attention=stuck` 附两次失败原因 |
| C3 | `pr.checks=failed` | steer 原会话附失败日志摘要去修 | ≤2 次 | `attention=decision` |
| C4 | `pr` 可合 + CI 过 + 策略判小改动/低风险 | 直接合并（记录合并人=bot + 依据） | 需 policy 授权；不在静默/冻结期；合并前重新核验 sha | 否则 `attention=review`（仅一种明确原因） |
| C5 | `pr.closed` 未合并 | `attention=decision`（要不要重开/放弃） | — | — |
| C6 | worker 会话静默 > T 或 lease 过期 | 探测 `session.liveness`：活着→仅记录；已结束→同会话续作或按 attempt 重派（**优先复用会话**） | 同会话续作优先；重派 ≤ 2 | `attention=stuck` |
| C7 | 引擎重启后存在 running issue | 探测 worker 会话真实状态：活跃/已完成→保持；确认已死→续作/重派；**未知不得写 waiting** | 仅在探测为 ended 时降级 | 记 `verify.unknown` 并稍后重试 |
| C8 | `before_delivery.failed(missing changed files)` 但 `taskKind≠code` | 视为通过（按任务类型门禁） | — | — |
| C9 | result 的 PR 链接非真实仓库/占位 | 拒绝回填，标记 `attention=input` 让 worker 补真实 PR | — | — |
| C10 | 投递失败 / 外部服务不可用 | 通道熔断，停止逐条重试；本地 Inbox 记一条系统事件 | 同通道 1 次提示 | 通道置为 degraded，等人工或恢复后自动探测 |
| C11 | `human.cancelled/closed` | 终止一切自动动作；任何旧 lease/recovery 不得复活 | 硬规则 | — |
| C12 | 开单需求识别 | 引擎按 `turnId` 取原文；同轮多诉求按指纹拆多单；仅「同诉求重试」复用 | — | — |

设计原则：

- **确定性工作不给 LLM**：C1–C12 全部是引擎代码/配置，可单测。LLM 处理规则没有覆盖的新情况，以及与人沟通。
- **默认动作 = 先查事实再决定**：C2/C6/C7 的第一步都是取真实事实（会话、PR），永远不基于看板文字。
- **每一次自动动作可审计**：`action.requested/completed/failed` 进事实日志；UI 能看「系统替你做了什么、为什么」。
- **策略可配置**：用户说「以后这类不用问我」→ 改一条 policy（例如 `auto_merge.max_risk=small`），有版本、有审计、在设置页可见；Bot 不再靠记忆执行。

### 6.5 注意力路由（Attention Router）

输入：视图变化 + 当前策略；输出五种之一：

| 输出 | 何时 | 行为 |
| --- | --- | --- |
| `silent` | 可自愈异常已被 C1–C9 处理；无实质变化 | 只写事实/看板；**不叫醒任何 LLM** |
| `board` | 进度信息（worker 阶段、PR 已建待审） | 更新 Issue 行/看板，不推送 |
| `digest` | 一段时间内的汇总（如 30 分钟沉默但有进展） | 最多一条摘要，合并多条 |
| `wake_main` | ① `attention` 出现/变化（需要人决定、授权、卡住）② 阶段成果（PR 已合并、Issue 完成）且该 Issue 上次通知后无同类 ③ C4 自动合并前的「通知性告知」（不要求回复） | 打包**结构化简报**（事实 + 建议动作 + 链接）注入主会话一次；模型只负责措辞与后续对话 |
| `push_channel` | 用户在飞书等渠道主动开启推送，且满足 `wake_main` 条件 | 走渠道 Outbox；失败由 C10 熔断，绝不通过同通道回灌成新回合 |

去重与合并规则：

- 键 = `(issueId, episode, kind)`；**同一 episode 同一 kind 只通知一次**；内容有实质变化才允许再次通知，且合并为「更新」而非新消息。NIA-71 的 6 次 `Issue 回报` 会变成 1 条。
- 每个 episode 最多唤醒主会话 1 次主动 + 1 次升级（如自动解冲突失败）；其余静默。
- 通知只有两类值得打断人：**需要你决定**、**值得知道的里程碑**。其余是看板。
- 所有「待你决定」汇总成 **Inbox**（已有 `InboxItem` 的基础）：每项带 question / options / since / 关联 PR；解决即关闭 episode。

### 6.6 会话层与 Bot 工具面

- 主会话 = 对话与判断，不再是状态机的一部分。被路由唤醒时，第一件事读 `IssueView`（已是新鲜的）。
- 工具（替代 `bot_ticket_update` 写状态）：
  - `bot_issue_view(id?)`：四维视图 + `verifiedAt`/`stale` + `derivedFrom` + 建议动作；
  - `bot_worker_tail(issue, n)`：**按需**读 worker 会话最近活动（异常时默认第一步）；
  - `bot_pr_inspect(issue)`：实时核验 mergeable/CI/review（UI 和 Bot 同源）；
  - `bot_command(issue, kind, args)`：提交命令（retry / resume / steer / answer / merge / close / reopen），引擎做权限与策略校验并返回命令 id；结果以事实回来。**没有直接改 status 的工具。**
  - `bot_rule_propose(scope, change)`：把用户口头授权变成 policy 变更（需用户在当时语境确认过的 `turnId`）。
- 提示词/Skill 只写**判断与沟通原则**（见 §8.3），不再承载系统一致性规则。
- 「观测浅」的兜底：当 `attention` 存在或用户询问状态时，Skill 要求先看 `bot_issue_view` 的 freshness；若 `stale` 或异常，必须调用 `bot_worker_tail` / `bot_pr_inspect` 之一，才能下结论；禁止只复述看板。

### 6.7 心跳与监听层的归宿

- **监听层 → Signal 接入 + Reconciler**：不产出「给主会话的话」，只产出事实与视图。GitHub 侧无 webhook 时用轮询兜底（打开的 PR 30–60s 一次；可按仓库限流）；Nia UI 的人操作直接在 RPC 入口写 `human.*` 事实；worker 会话沿用 watcher 并加**会话存活探测**。
- **心跳层 → Sweeper + 摘要**：
  - 每秒级：不需要；事件驱动即可。
  - 每 30–60s：对 `lifecycle=open` 的 Issue 做定点核验（会话 liveness、PR 状态），覆盖「事件丢了」的情况；只写事实，不叫 LLM。
  - 每 30+ 分钟或用户设定的周期：若存在 `attention` 未处理且从未提醒、或沉默很久仍有 open issues → 生成一条 digest。HEARTBEAT.md 只在 digest 轮作为模型清单；它不再负责「发现问题」。
  - 证据：当前心跳 0 次运行、配置复杂且用户无感——**不要先修心跳**；单一事实源落地后，大部分心跳需求自然消失。

### 6.8 与现有模块的映射

| 现有模块 | 处置 |
| --- | --- |
| `crates/bot/src/state.rs` | 退役为「视图展示标签」的小函数；`ticket_dispatches` 保留为命令账本基础（attempt/lease 概念保留，但 lease 过期只产生事实，不直接写状态） |
| `store.rs` 的 `update_ticket_status` / `SetTicketStatus` / `RetryTicket` 等 | 改为写事实（`human.ticket_status_set` 等）或提交命令；状态由 reducer 派生 |
| `reconcile.rs`（auto 改 running→waiting） | 纳入 reducer/策略 C2–C9；删除 `auto: running→waiting` 抖动路径（先检查 `session.liveness`） |
| `recovery` / `lease::recover_stale` | 改为 C7：只发事实，探测后决定；人已终止的 issue 直接跳过 |
| `watcher.rs` | 保留为 worker 会话事实源 + 增加 `session.heartbeat/liveness`；交付检查按 `taskKind` 分 |
| `reporter.rs` | 拆成「事实产出」与「注意力路由」；删除固定模板通知直接注入主会话的做法 |
| `supervisor.rs` / `scheduler.rs` | 消费命令（dispatch/resume/steer/merge），不直接改状态 |
| `frontdesk.rs`（任务板） | 升级为 `IssueView` 摘要：执行态、交付态（PR + mergeable + CI）、注意力原因、`verifiedAt`；异常高亮 |
| `rotate.rs`（换脑） | 交接材料改为「视图摘要 + 有效规则 + 未决 Inbox」，不再贴 MEMORY.md 前 200 行噪声；主会话可轮换，因为真相不在对话里 |
| `feishu.rs` / `channel_host.rs` / `outbox.rs` | 渠道 = 传输 + 会话线程；入站消息 = `human.message` 事实；出站走注意力路由 + Outbox；失败熔断 |
| MCP `bot_ticket_*` 工具 | 增 `bot_issue_view / bot_worker_tail / bot_pr_inspect / bot_command`；`create` 改为引用 `turnId#item`；`update` 不再接受任意 status（或映射为 command） |
| 提示词模板 `crates/bot/templates/*` | 只留人格、沟通、判断原则与 Skill 索引；策略与门禁移出提示词 |

### 6.9 Channel 会话（回应你第 1 条分层）

- 保留：渠道有独立的**会话线程**（独立 chat/上下文、独立收发通道、话题绑定 worker 直连——NIA-63 的方向）。
- 调整：同一 Bot 的多个渠道线程是**同一视图的不同对话入口**；`attention`、Issue 状态、记忆、策略全局唯一。渠道线程结束/重启不丢状态，因为它本来就不持有状态。
- 渠道上的用户操作（回复、点按钮、手动合并）与桌面操作产出相同 `human.*` 事实。

---

## 7. 把共性问题沉淀下来：规则 / 自动化 / Skill

### 7.1 项目规则（写进 `AGENTS.md` 或评审清单，可逐条核对）

1. **单一写者**：只有 projector/reducer 能写 Issue 投影；任何 `UPDATE tickets SET status` 形态的新代码在评审中拒绝（含 recovery、auto、delivery、工具层）。
2. **事实先于状态**：新增自动化前先问「它观察的是什么事实？这条事实谁发、幂等键是什么、observed_at 从哪来？」
3. **人定不可逆**：`actor=human` 的取消/关闭/合并/手动状态是终态覆盖，自动化与恢复逻辑不得改写；要重开只能新的人操作。
4. **异常先分类再动作**：可自愈 → 策略自动动作（有预算）；需要判断/授权 → `attention`；信息不足 → 先取事实（会话尾部、PR 实时状态），不得直接把「未知」变成 waiting，也不得凭看板文字问用户。
5. **没有新鲜度的事实不能作为结论**：任何对外汇报必须引用视图里的 `verifiedAt`；`stale` 时先核验再说。时间一律用用户本地时区。
6. **通知是稀缺资源**：新通知先回答三问——是否要人做决定？是否与已送达通知有实质不同？是否在静默窗口？否则只进看板。同一 `(issue, episode, kind)` 只提醒一次。
7. **纠错必须升级**：每次用户纠正，三选一落地：policy 变更 / 回归场景（eval）/ 仅当纯偏好才进 memory。**只写 memory 不算处理**；工单 brief 里也要写明是 policy 还是 eval。
8. **provenance 归引擎**：开单、steer、回答都引用 `turnId#item`，原文由引擎解析；任何要求模型「逐字复述用户原话」的新校验一律不通过评审。短回复（如「ok」「开」）不得作为可转发正文进入 worker 会话。
9. **交付证据按任务类型且必须真实**：`code` 需要 changed files + 真实 PR；`merge/ops/sync/research` 不要求 changed files，但要求对应证据（合并 sha、同步结果、报告）。PR 链接必须来自 PR API 校验，占位/臆造链接拒绝回填。
10. **Memory 准入**：自动生成的命令/验证日志、一次性 CI 细节不得写入 `MEMORY.md`；只收用户偏好、项目约定、已定决策；`MEMORY.md` 设上限并按主题拆分，换脑交接只带有效规则与未决项。
11. **授权是配置不是记忆**：Bot 能自动做什么（自动合并门槛、可自行解冲突、可重开等）写在 policy 配置里并可在设置查看；不接受「只记在记忆里」。
12. **worker 交付契约**：结束前自检 `gh pr view --json mergeable,statusCheckRollup`；有冲突先解；验证被环境阻塞时也必须 commit + 开 draft PR + 报告卡点，禁止留未提交改动消失。

### 7.2 自动化（编号即实现清单，按 §9 排期）

| 编号 | 自动化 | 对应根因 / 规则 |
| --- | --- | --- |
| A1 | **Fact Log + Reducer/Projector**（四维 IssueView、revision、drift 自检、`derivedFrom`） | R0 / 规则 1、2 |
| A2 | **Human Override Guard**：所有 `human.*` 终态事实优先；自动化写前校验 | tk-33 / 规则 3 |
| A3 | **Session Liveness & PR Poller**：对 open Issue 每 30–60s 定点核验会话与 PR（mergeable/CI/review/merged），写事实；PR merged 即时事件优先 | R0、R1 |
| A4 | **Converger 规则 C1–C12**（冲突自动解、CI 修复、小改动自动合、合并即收尾、卡死探测、恢复不误判、按任务类型门禁、真实 PR 校验） | R1、R4 / 规则 4、9 |
| A5 | **Action Ledger**：命令幂等键、attempt 预算、冷却、结果回写事实、可审计 | 规则 2、4 |
| A6 | **Attention Router + Inbox**：episode 去重、合并、静默窗口、摘要、`wake_main` 结构化简报、通道失败熔断 | R2 / 规则 6 |
| A7 | **Turn Provenance**：引擎为每条用户消息生成 `turnId` 与原子诉求拆分；开单/steer 只引用 id；删除逐字复述校验与粗粒度同轮判重（改为诉求指纹） | R4 / 规则 8 |
| A8 | **Correction → Rule/Eval Pipeline**：检测用户纠正 → Bot 产出 policy patch 或回归场景 → 用户确认 → 写入并在回放集上验证 | R3 / 规则 7、11 |
| A9 | **Memory 卫生**：清掉现有 351 条自动验证日志；候选准入白名单；容量上限；换脑材料改版 | R3 / 规则 10 |
| A10 | **Worker 验证资源治理**：隔离 target 或验证排队；worker.md 交付契约；受阻也要 commit+draft PR | R5 / 规则 12 |
| A11 | **看板/收件箱改版**：展示执行/交付/注意力四维 + `verifiedAt` + 「系统已自动处理」记录 | R1 / 规则 5 |

### 7.3 Skill 草案（放 `crates/bot/templates/skills/`；这里是内容规格）

**S1 `anomaly-triage`（异常研判，替代「看板复述」）**

- 触发：收到 `attention` 简报、worker 异常回报、用户问「怎么样了」。
- 步骤：读 `bot_issue_view` → 若 `stale` 或异常，先 `bot_worker_tail`（最近活动/最后一句）与 `bot_pr_inspect` → 按表分类：
  - 可自愈且未到预算 → 提交命令（或确认 converger 已处理），告知用户「我已让 worker 处理」而不是问「要不要处理」；
  - 超预算 / 需要取舍 / 权限 → 进 Inbox，一句话问题 + 选项；
  - 事实不足 → 继续取事实，不得猜测后问人。
- 禁止：只复述工单状态或看板摘要；在未核验时给出「PR 没问题/已合并」；重复询问已在 policy 授权的事。

**S2 `delivery-check`（汇报 PR 前的检查）**

- 必须核验：PR 真实存在且属于目标仓库；`mergeable`；CI 状态；是否有冲突/未解决评论；改动范围与 brief 一致；证据与任务类型匹配。
- 输出固定为：状态 / 证据（带链接与核验时间）/ 还剩什么。冲突或 CI 红不得汇报成「已完成，等你审核」。

**S3 `close-out`（收尾）**

- 触发：`pr.merged`、用户确认已完成、或收尾命令返回。
- 动作：核验 merge sha → 提交 close 命令带证据 → 一句话告知；**不再请示**。
- 禁止：在已验证完成时问「要不要置 done」。

**S4 `rule-capture`（把纠错变约束）**

- 触发：用户纠正 Bot 行为、说「以后…」「别再…」「不用问我」。
- 步骤：判断类别：偏好/语气 → `bot_memory_remember`；可判定行为规则 → `bot_rule_propose`（给出 policy diff，例如 `auto_resolve_conflict=true`、`auto_merge.max_risk=small`）；流程/判断方法 → 更新对应 Skill 或提出 eval 场景（用本次事故作为回放输入）。
- 回复用户：说明落到哪一层（策略/技能/记忆）以及从何时生效。

**S5 worker 侧契约（`worker.md` 增补）**

- 报告固定四段：状态（done/blocked/needs-decision）、做了什么、证据（PR 链接 + mergeable + CI + changed files 或合并 sha）、剩余/风险。
- 发现 PR 冲突或 CI 红时先自修再交（阈值内）；验证受阻也必须 commit + 开 draft PR + 报告卡点。
- 不得把 command 输出/验证命令当作结论；结论必须能复现。

---

## 8. 分阶段落地与验收

### P0：止血（1–2 天，不改架构也能做；对应规则 3/6/10）

1. **通知去重与熔断**（A6 最小版）：`reporter/router` 按 `(ticket, kind, episode)` 去重；同签名不再开主会话回合；Channel 失败不走同通道回灌，改为本地一条系统事件 + 通道 degraded。**验收**：回放 NIA-71（6 条回报→1 条）、NIA-73（5→1）、Channel 故障（16→1）。
2. **Human Override + Recovery 探测**（A2/C7）：recovery 前先看 worker 会话真实状态（活跃或已结束都不写 waiting）；已被 owner 取消/关闭的单任何自动路径跳过。**验收**：tk-33 场景 0 重派；NIA-51/53/61/62/63 重启场景 0 `running→waiting(unblock)`。
3. **删除 `auto: running→waiting` 抖动路径**，PR 待审只在「确实需要人审」时设 attention。**验收**：NIA-73 场景状态事件 ≤ 5 且 0 抖动。
4. **Memory 卫生**（A9）：清掉 351 条自动命令日志；关闭/白名单 `bot-memory` 自动 accept；换脑材料改为有效规则 + 未决 Inbox。**验收**：`MEMORY.md` ≤ 50 条且全部可读。
5. **开单协议改引用**（A7 最小版）：引擎按 `turnId` 取原文；删除「逐字引用」校验；同轮多诉求按需求内容指纹拆分；短回复不作正文转发。**验收**：同一条含 3 个需求的消息一次开出 3 张单；带附件消息 0 失败；worker 会话不出现用户原话气泡（NIA-74 场景）。
6. **看板显示新鲜度与真实交付态**：`verifiedAt`、PR mergeable/CI、attention 原因；冲突/CI 红一眼可见。

### P1：事实流与策略（约 1 周）

- A1 Fact Log + Reducer + 四维 IssueView（替换写 status 的所有入口）；
- A3 会话存活轮询 + PR 状态轮询（含 `pr.merged` 事件补全）；
- A4 C1–C9 策略 + A5 Action Ledger（冲突解、CI 修、小改动自动合并、合并即收尾、卡死探测、门禁按任务类型、PR 证据校验）；
- A6 Attention Router 完整版 + Inbox；
- A11 看板改版。
- **验收回放集**（把 §2 的真实事故做成测试场景）：
  - NIA-34/35/36 已合并→秒级 completed；
  - NIA-41/48 合并类工单不因 missing changed files 重试；
  - NIA-67/71 冲突自动 steer 原会话并解决，超限才找人；
  - NIA-52/54 同轮多单正确拆分；
  - NIA-68 回执只出现一次且视图始终显示真实状态；
  - 用户手动合并/打断/改状态/发消息 → 对应事实在 1–2s 内进视图，相关 episode 关闭。

### P2：判断、学习与渠道（持续）

- Skill 包 S1–S4 上线并纳入提示词索引；
- A8 纠错 → 策略/回归场景流水线（每张「用户纠错」工单产出至少一个 eval fixture）；
- 渠道线程视图化（在事实层之上复盘 Feishu 重构）；
- Sweeper/摘要取代现有心跳配置（先删复杂度，再按数据决定是否保留 digest）。

### 指标：基线 → 目标

| 指标 | 基线（12-25→12-29） | 目标 |
| --- | --- | --- |
| 引擎通知触发的助手回合 / 总助手回合 | 80 / 173 = 46% | < 10% |
| 助手回复 ÷ 用户主动消息 | 173 / 93 ≈ 1.86 | ≤ 1.1，且只对用户或需决定项 |
| 同一 Issue 同类重复通知 | 最高 6 次 | 0 |
| 单 Issue 状态事件数（上限） | 29（NIA-73） | 正常 ≤ 6，0 抖动 |
| 被多次派发的 Issue | 20/75 (27%) | < 8% |
| 重试 Issue（attempt≥1） | 23/75 (31%) | < 15% |
| PR 合并 → Issue 到终态延迟 | 分钟~小时（部分需 NIA-48 手工同步） | < 10s（自动） |
| 冲突/CI 红有自动动作的比例 | 0（全部转 waiting） | > 80%（超限才升级） |
| 用户对 Bot 行为本身的纠错条数 | 12-29 单日约 12 条 | ≤ 1 条/日并持续下降 |
| `MEMORY.md` 有效条目占比 | 2.5% | > 90% |

---

## 9. 取舍、风险与不做的事

- **不做「Bot 直接写状态」的任何兼容**：迁移期保留旧字段做只读镜像，但任何写路径必须走事实/命令；否则振荡会回来。
- **不给每条 GitHub 事件都开主会话**：路由的白名单只有「需要人」「里程碑」；其余静默。宁可少说一句，不可再刷屏。
- **不先做心跳与复杂配置**：心跳 0 次运行已经是证据；先做 Sweeper，摘要按需再开。
- **不把自动合并做成无边界**：默认策略只覆盖「小改动、无冲突、CI 过、用户已授权」；不确定的一律 `attention=review`，并明确写出原因。风险判断本身留审计记录。
- **状态维度迁移有成本**：wire 类型、UI、MCP 工具的 `status` 字段需要兼容层（旧客户端读展示标签）；建议 `IssueView` 先在账本与引擎内部建立，UI 通过派生标签过渡。
- **LLM 的角色被有意缩小**：它负责理解需求、解释、沟通与处理规则外的新情况；常规收敛全部交给确定性策略。这会让 Bot「看起来没那么万能」，但更可预测、更可测、更便宜。
- **已知残余**：共享 cargo/构建资源竞争（A10）属基础设施问题，不解决会让 worker 仍然容易「验证跑不成」；它和状态机是正交的，但应一并排进 P1。

---

## 附录 A：证据索引（可复核）

- 账本：`~/.nia/workspace/bots.sqlite3`（`tickets`、`ticket_events`、`ticket_dispatches`、`bot_reports`、`bot_heartbeat_runs`、`bots.heartbeat_json`）。
- 主会话：`7d5b111c-fbf2-54d9-9ccc-885ef2fb6328`（当前，12-25 13:53→12-29 17:57）、`9b4c0a0a-…`（12-25）、`aa49955c-…`（12-15→12-24）。
- 关键事件：
  - NIA-73：22 条 `auto running→waiting`（单分钟）；`reconcile.rs` 只按 live dispatch 租约判断（NIA-75 的根因说明）。
  - NIA-51/52/53/61/62/63/71/74：`recovery` 的 `running→waiting(unblock)` 与 Bot `waiting→todo`、调度器 `todo→running` 形成循环。
  - tk-33：6 个不同 worker 会话；用户取消后仍有重派与失败回执。
  - NIA-41/48：`before-delivery 检查失败：missing changed files` 误判；NIA-48 误引用 PR #179。
  - 12-28 11:10–14:18：16 条 `Channel 投递失败` 通知，报错均为 `specify at least one of --chat-id or --user-id`（NIA-47 修复）。
  - `MEMORY.md`：360 bullet / 351 条「项目验证命令通过」。
