# 《Bot Issue 流程复盘与重构设计》反对者评审与重估

> **后续决策**：本评审保留为证据与反例记录；其中 v2 不是实施建议。推荐方案见[以交付结果为中心的设计](2026-12-29-bot-outcome-driven-design.md)，它同时否定主分支以工单状态驱动的行为和 v2「单一值班员」作为主架构。

> 评审对象：`docs/plans/2026-12-29-bot-issue-flow-redesign.md`
> 日期：2026-12-29
> 复核基线：`origin/main` = `12afdf2f`（12-29 17:47）；worktree HEAD = `972189ba`（12-26 14:40），落后 126 个 commit
> 复核数据：`~/.nia/workspace/bots.sqlite3`、`/tmp/bot-analysis/main_7d5b111c.json`
>
> **判决：目标不动；因果一半成立；方案形态大半推翻。** 三条成立（要事实、要有新鲜度、通知要路由），三条已被证伪或过期（「投影层缺失」、NIA-73 抖动「证明」多写者、「不是模型不聪明」），其余是 1–2 天可以验证的小改动被写成了 1 周的重构。

## 0. 先给最尖锐的一句

原方案拿一份 12-26 的代码当「现状」，去建一套 `origin/main` 在 12-28 22:32 就已经有的投影层；又用它自己（投影重构）刚造出来、当天 17:57 被修掉的 NIA-73 抖动，来证明「状态必须事件溯源化」。
把这两件事剔掉，剩下的方案不是零，而是**很便宜**：修完投影的尾巴 + 给视图加 `observed_at` + 一个受三条硬约束的「值班员」（LLM）。这是 §4 的 v2。

## 1. 最强反对：七条证据

### E1 基线过期 126 个 commit：方案要建的投影层，12-28 就在 main 上了

- 数据：`git rev-list --count HEAD..origin/main` = 126；`git diff --shortstat HEAD origin/main` = 159 files, +36923/−2262（只看 bot 相关 40 files, +17924/−1108）。原方案正文没有出现 `projection.rs`、`binder.rs`、`control_stage`、`heartbeat.rs`。
- `5568eb46`（12-28 22:32）「引擎：实现工单状态投影与主动汇报心跳」已经落地：
  - `crates/bot/src/projection.rs`（806 行）：纯函数 `project(ticket, session, delivery) -> TicketView`；注释原话「The status column is only a cache of this」；`control_stage`（queued/open/closed）是持久控制面。
  - `crates/engine/src/bot/binder.rs`（285 行）：常驻 binder，`sync()` 是唯一写路径，注释原话「never written independently by watcher, reconcile, RPC or a Bot tool」。
  - `heartbeat.rs`（520 行）、`ReportPolicy.silent_progress` 默认 true、reporter 的 15s `merge_gate` 也都在。
  - 账本佐证：`ticket_events.kind='projection'` 117 条，从 12-29 16:05:26 开始 → 新投影 16:05 已上线。
- `cda8d861`（12-29 17:29，NIA-73）也已做了：`bot_ticket_get` 返回 delivery；`bot_rule_remember` 写 SOUL.md（每轮当指令读）；prompt 要求异常时先读 worker 会话/PR；conflict/ci_failed/review 自动在同一 worker 会话续作。
- 后果：
  1. 照 §6.3 再造「四维 IssueView + reducer + 事实日志」= 在已有投影上再叠一套；两套对同一 `status` 各算各的 → 必再造一次 NIA-73 式互盖。
  2. §6.8 的「现有模块处置表」整张没有 binder/projection/heartbeat，是 12-26 的旧世界，在它之上排期会重复建设。
  3. 评审任何方案前先 `git fetch && git log HEAD..origin/main --oneline | head`。

### E2 原方案的头号证据（NIA-73 抖动）是投影重构自己造的，17:57 已修

- `27e17541`（12-29 17:57）「引擎：修复等待审核工单的状态抖动」commit 原文：
  > 引擎重启或续作轮次没有活租约时，reconcile 每 30 秒仍凭工单结果里的 PR 把 running 改成 waiting(review)，而 binder 按实时会话又投影回 running，两边互相覆盖……
  修法只改 `crates/engine/src/bot/reconcile.rs` 一处：`binder::worker_is_active(deps, &ticket)` 为真就跳过；+87/−22。
- 账本原文：17:34:40 → 17:45:40 每 30 秒一轮（跨 11 分钟，不是「同一分钟」），`auto running→waiting review` 23 条与 `projection binder waiting→running` 41 条交替（NIA-73 共 83 条事件）。
- 这不是「6 个写者各自凭局部事实乱写」，是**旧 reconcile 没退役 + 新 binder 已上岗**，同一真相的两种实现打架。它证明的正好相反：**投影方向对，把剩下没迁的写者迁完**。原方案说「NIA-73 的 29 条会变成 0——因为只有一个写者」；27e17541 在没有事实日志、没有四维的情况下已经让它趋近 0。

### E3 剩下的写者还在，且主要写路径没有 CAS：「单一写者」是未完成项，不是新设计

- `origin/main` 仍有 10 处生产代码直接调 `set_ticket_status`：`frontdesk.rs` 2、`reconcile.rs` 2、`service.rs` 3、`watcher.rs` 2、`rpc.rs` 1（`set_ticket_status_by_hand`）。
- 12-29 的 status 事件：auto 34 / bot 23 / delivery 13 / worker 6 / recovery 5 / owner 1 = 82，另加 binder 的 117 条 projection。**单写者还没成立**。
- `set_ticket_status` 是 SELECT → if current.status == status return → UPDATE ... WHERE id：**没有 `AND status = ?old`**（`claim_ticket` 的 `WHERE status='todo'` 是好样板）。两个并发写者都能从 running 进去，都发一条 from=running 的事件。换事实日志不会自动治 TOCTOU；`UPDATE ... WHERE status = expected` + 受影响行数才是。`apply_projection` 同样没有 `WHERE` 条件。
- 所以「状态」这一章只需三行：10 个旧写者改成提交事实/命令 → `apply_projection` 加 CAS（revision）→ binder 是唯一入口。不需要第 5 个表。

### E4 「不是模型不聪明」不是事实，是尚未检验的假设（方案最大的认识论漏洞）

- 唯一证据是 12-29 16:11 用户一句「冲突自动解、小改动自动合」之后 Bot 连合 4 个 PR。这最多证明「最近一轮 prompt 里有指令就照做」，和「说了三遍还是会问」是同一枚硬币——不证明「能力早就在」。
- 没有控制变量：没有「同一批案例，补事实前后模型判断正确率」的对比。与「模型够聪明，只是没看到事实」同构的还有一个假说：**173 轮上下文 + 46% 通知把它淹了**（方案自己 R2 写了）。两者出路完全不同。
- 最便宜的证伪：拿 NIA-68/71 等 10 个案例，给干净上下文的新模型只喂 `TicketView` + worker 尾部 + `gh pr view --json mergeable,statusCheckRollup` 原文，看能不能判对。若这会了 → 补事实就够，不必四维/事件溯源；若还不会 → 只改事实层不够。这个 A/B 没做，就不该把「不是模型不聪明」当结论。
- 而且方案说「LLM 的角色被有意缩小」「确定性工作不给 LLM」，却把用户的核心要求写成「要聪明」。C1–C12 表外的新异常没有人接 → 越像工作流引擎越不聪明。必须留「不认识 → 值班员（LLM）带事实来判」的常设通路。

### E5 数字自己没对上；「6 个写者」的计数方式也不成立

- §2.1 写「313 条 status 事件」，列的六项 133+57+50+27+18+4 = **289**；`select count(*) from ticket_events where kind='status'` 也是 289。NIA-73 的 auto→waiting 实为 **23** 不是 22，抖动跨 11 分钟。说明表格改过没复算——所有论据要重新用一条 SQL 核。
- 旧 `state.rs` 说「Everything that moves a ticket goes through transition」（而 `complete_ticket` / `claim_ticket` 里还有几个不走它，更说明原来就没人守「唯一写者」）。所以「6 个写者各写各的、没有规矩」也不准：规矩有，缺的是原子性与收敛。
- 我复核可站住的：75 tickets / 71 done / 20 多派 / attempt 分布 0:52,1:13,2:5,3:5 / NIA-73 29 条 status / MEMORY 351/360 / heartbeat 0 行 / 77 条通知占 37911 字符（53% 的助手字，承载 39/121 次带工具的回合）。「100% 换来回复」是结构性事实（消息必被回复），不是浪费的证据——真正能说的是这 53% 的字符与 45% 的回合。

### E6 没被排除的替代解释

- **上下文**：346 条、每 33k tokens 换一次脑、换脑材料是 MEMORY.md 前 200 行（351 条噪声）。可以量「错误率 vs 对话深度」曲线再说话；原方案把它归到 R2 却没量。
- **before_delivery 的 changedFiles**：NIA-41/48/29/31/32/tk-33 的返工都因它；这是 10 行 taskKind 判断，不需要四维。原方案把它写进 R4 协议，却让 R0 背了「根因」的锅。
- **授权没有 UI**：用户说「以后别问我」可能只因为根本没地方配 policy——加个开关就好，和状态机无关。
- **优先级**：数据里 71/75 张 Issue 是 done（95% 完成），你只看到 5 天最坏的一段，没有分母/对照。

### E7 成本与可逆性：方案的「P1 一周」是没有闸门的重写

- `5568eb46` 一天改 30 文件 +3.3k 行（projection 806、binder 285、heartbeat 520、test 494…），**还没清完旧写者**。原方案还要加：事实日志/四维 reducer/C1–C12/action ledger/attention router/inbox/policy 版本 + proto/UI/MCP 兼容 → 按仓库「每次改动过 30+ crate check」的体质，一周不可能。也没有任何「两周 xx 不降就停」的 kill criterion。
- §9 自相矛盾：「迁移期保留旧字段做只读镜像」+「任何写路径必须走事实/命令」——那谁生成镜像？又会出现第二套投影第二套写。
- 没有反证条件：原方案所有验收都是「回放成功」。要加：如果 D1–D3（§4.6）做完而指标没动，**承认因果模型错**，转模型/prompt。

## 2. 边界与反例（v1 会被打穿的具体场景）

| # | 场景 | 原方案会在哪里错 | 必须补的约束 |
|---|---|---|---|
| B1 | 新 PR / 刚 push 的 `mergeable` 是 null/UNKNOWN（GitHub 异步算） | C2 把它当非 MERGEABLE → 自动 steer 解冲突 | mergeable 三值；UNKNOWN 不得触发任何动作 |
| B2 | webhook 至少一次、可乱序 | 旧 sha 的 conflict 覆盖新 sha 的 passed | key 需 `(subject, headSha, revision)`，旧事件丢弃 |
| B3 | API 超时/限流 | 把「没观测到」写成「无冲突」或 `attention` | 三值 true/false/unknown；unknown 只重试、不做结论 |
| B4 | 一个 Issue 多个 PR（draft/重开/替换） | 哪个是 canonical 未定义 | 每个 Issue 的 canonical PR 绑定 + 来自 API 的 url/head |
| B5 | force-push / rebase 改 sha | 旧 CI 绿、旧 review 继续算数 | 所有证据绑 sha；sha 一变色作废 |
| B6 | 「小改动低风险」没定义 | 删一行测试也是「一行」→ 自动合 | 用 GitHub 的 required checks/protection；policy 只允许显式阈值，不自己猜 |
| B7 | CI 是 flaky | 立刻派 worker「修」 | 先 check re-run 一次；连续才动作 |
| B8 | 30–60s 轮询全部 open issue × API | 限流/带宽会在 500 个 issue 上崩 | 配额、退避、只查 revision 变了的 |
| B9 | 重启/回放 | 动作重放（重复 merge） | idempotency key + 先查外部现状；in-flight unknown-outcome 走查询不重试 |
| B10 | 新 fact 生成新 episode | 预算被重置 → 无限循环 | 预算键 `(ticket,rule,cause)` 跨 episode 有 TTL |
| B11 | 「人定不可逆」+ 点错/改主意 | 没有 reopen 口 → 只能改库 | 只有 `human.reopen` 能解；`human.*` 必须绑 actor+渠道，worker 文字不能冒充 |
| B12 | 用户气话说「以后别问我」 | 一句变全局 auto-merge | 限作用域、要确认、要审计；只认 `actor=human` 的 turnId |
| B13 | 用户点 merge 与 converger 同时 merge | 双动作 | 读 `view.revision` 做 fencing token，条件执行 |
| B14 | `verifiedAt`/stale 阈值 30s vs 30–60s 轮询 | 视图永远 stale → 每问必重查，慢、贵 | 改「as of observedAt」+ 仅动作前必须 fresh；阈值 = 轮询周期 × 2 + 宽限 |
| B15 | `derivedFrom[]`、事实日志无界增长 | SQLite 撑爆，每 30s 每个 issue 都写 | TTL + compaction + 保留每主题最新 N 条 |
| B16 | `SessionFact.present=false` 可能是切设备/没加载 | 当「worker 死了」→ C6 重派 | present 也三值 unknown；unknown 不得动作（C7 只对 restart 说过） |
| B17 | 删除 ticket/项目；delete_ticket 会连 ticket_events 一起删 | 事实/sidecar 成孤儿 | 级联；或以 ticket.id 作 join 不可删 |
| B18 | 同时两个 need（问题+审批） | 现 `Need` 单槽会覆盖 | need 可变多值或合并规则 |
| B19 | 以为去重能「77 条 → 1 条」 | 按 `(ticket,kind)` 只从 77 降到 41（差 20 条，26%） | 用内容签名（revision/hash）；「6→1」不是必然 |
| B20 | 「里程碑也 wake_main」 | 又回到 100% 回合 | v1 只 wake `needs_you`；里程碑只进看板/digest |

## 3. 改判表

| 原方案 | 复核判决 |
| --- | --- |
| R0「状态是被写出来的」是多写者 | **半对**。方向对，但 main 已做了大半；真正的下一步是「迁完旧写者 + CAS」，不是事件溯源 |
| R1 只读转述 | **维持**（最硬的一条） |
| R2 通知=回合 | **维持**，且 main 的 `ReportPolicy.silent_progress`/`merge_gate` 已部分着手 |
| R3 规则只活提示词 | **维持**，但 cda8d861 的 `bot_rule_remember`(SOUL.md) 是一半 |
| R4 provenance 归模型 | **维持** |
| R5 资源竞争 | 维持但**次要** |
| §6.2 事实日志 | **推翻**：`ticket_events` 已是 append-only 289 条，`project` 已经是纯 reducer |
| §6.3 四维 IssueView | **降级**：现有 TicketView 有 control_stage/need/worker，只差 `observed_at`/revision |
| §6.4 C1–C12 | **砍**：3 条硬约束 + 值班员 |
| §6.5 Attention Router 五输出 | **保留最小版**（needs_you 队列 + 去重）；先不要 milestone 唤醒 |
| §6.6 工具面 | **保留**，加 as-of；允许 triage 调 |
| §6.7 心跳→Sweeper | **修正**：heartbeat.rs 520 行 12-28 已写好、只是默认 off；「0 次运行」不是它没价值的证据 |
| §7 十二条规则 | 压到 5 条：single-writer+CAS、human-last、无事实不动作、通知稀缺、纠错落 eval |
| §8 P0/P1/P2 排期 | 重排为 D1–D3 一天实验（§4.6）；不许 1 周大干 |

## 4. 重新评估：v2「一条投影 + 一个值班员 + 三条硬约束」

### 4.1 目标回正

用户原话（核心要求）：「既要快速响应，又要很聪明地解决开发过程中的各种繁琐问题，**我只需要负责表达需求**。」
可检验的唯二顶层指标不是原方案那 11 个代理量，而是：
1. **无干预完成率**：从用户提出到终态，用户**不再说一句非需求的话**的 Issue 占比（基线待算）。
2. **非需求消息占比**：用户消息里纠错/催办/澄清的比例（原方案测 27/93 ≈ 29%）。
所有下层指标（通知回合、状态事件数）只是手段，别搞反。

### 4.2 A. 一条投影：把这半周做完，不新造东西

- 以 origin/main 为基线。`project()` 就是 reducer；`ticket_events` 就是 log。**不要 second store、不要 fact log**。
- 把 §E3 的 10 个 `set_ticket_status` 写者改成「发事实/命令」→ 只走 `binder::sync` / `apply_projection`。
- **CAS**：`UPDATE ... WHERE id=? AND last_seq=?` / revision 不匹配就重读→重算→重试（有界）；`claim_ticket` 的 `WHERE status='todo'` 是现成样板。
- **`TicketView` 加 `observed_at` + `view_revision`**：worker 会话的 updated_at、PR 的 `gh pr view` 时间；界面/prompt 都说「as of HH:MM:SS」。不叫 `verifiedAt`（那是个假承诺）。
- 四维**不造新类型**：`control_stage`=生命周期，`worker`=执行，`need`=注意力，`delivery record/result`=交付。手写一个 `display_label(view)` 给列表用。
- 验收：生产代码 `set_ticket_status` grep = 0；NIA-73 回放 0 抖动；这一步预计 1–2 天，不是 1 周。

### 4.3 B. 三条硬约束（代码，不是 LLM）

1. **human last**：`actor=human` 的终态（取消/关闭/合并/手动状态）不可被任何自动路径覆盖；只有更晚的 human reopen 能解。
2. **动作账本**：命令带 idempotency key、跨重启持久化、每条 `(ticket, rule, cause)` 有预算（如 2 次/小时、指数退避），超限 → 带两次失败原因的 `Need`。有审计、UI 能看「系统替你做了哪步」。
3. **无事实不行动**：任何自动动作前必须从 source-of-truth 重读 + 记 `observed_at`；stale/unknown → 只读不写。

### 4.4 C. 一个「值班员」（把「聪明」放回 LLM）

- 不是把 C1–C12 写死：一个**结构化单次调用**（可用便宜模型）：
  - 输入：`TicketView` + worker tail 最后 K 条 + PR 事实（`mergeable/statusCheckRollup`——`source_control.rs` 已有）+ policy。
  - 输出 JSON：`{decision: ignore|tell_user|act, action: {name, args}, why}`，`action` 限定：`steer_worker | retry_check | merge | close | reopen | ask_user | noop`。
  - 触发：`conflict` / `ci_failed` / `worker_ended` / `pr_closed` / `need_new` / 用户问。
  - 规则层先便宜过滤（已知的 3 条硬约束 + 幂等）；**未命中交给值班员**。
  - 硬约束包住：它只能提命令，引擎决定是否允许；不下结论不行动。
- 这是「聪明」唯一可能来源：小上下文 + 新鲜事实 + 有权限做事。原方案的「确定性工作不给 LLM」把它删掉了。

### 4.5 D. 授权是产品，不是记忆

- 设置页一个 `policy`：`auto_merge: none|small|all`、`auto_fix_conflict: on/off`、`auto_retry_ci: on/off`、`ask_me_when: ...`。
- 用户说「以后别问我」→ Bot 提一条 policy diff、要确认 → 写入并审计（复用 `bot_rule_remember` 的 turnId 确认）。不从一句气话自动推全局配置。
- `before_delivery` 按 taskKind（10 行）；`bot_rule_remember` → 可核对的 policy/eval，不只 SOUL.md 一行。

### 4.6 E. 先跑 3 个 1 天实验（在动手大改前）

- **D1（0.5d）**：merge main → 清 10 个旧写者 → CAS → 回放 NIA-73。通过线：回放 0 抖动、无新 `auto running→waiting`。
- **D2（0.5d）**：给 view 加 `observed_at`/revision；`bot_issue_view` 带 worker tail + PR `mergeable`；prompt 强制「无 as-of 不下结论」。拿 10 个真实案例给新上下文模型，看正确率。通过线：≥ 8/10。
- **D3（1d）**：通知闸门：`(ticket,kind,result_revision)` 去重 + 每 episode 1 次唤醒 + needs_you 队列。用 7d5b 的 77 条回放：数清能压到多少（别先承诺 6→1，按签名算）。
- **冻结线**：D1–D3 没做完/没动这两个顶层指标前，**不写** fact log/四维/converger/attention router/action ledger。
- 若 D1–D3 做了指标不动 → 承认因果错了，转去查模型/上下文/prompt 的 A/B。

### 4.7 一句话 v2

> 把 main 已经开始的投影收尾（旧写者归零 + CAS + `observed_at`），加三条硬约束，把「异常该怎么办」交给一个只拿新鲜事实、只能下有限命令的值班员（LLM）；不做事实日志、不做四维、不做 12 条规则。

## 5. 我自己的可错点

- 「main 有 projection」不等于它好：806 行的 `project()` 自带 6 级 precedence（1–6），本身就是隐式规则表——原方案也有的问题。review main 的这批代码也要做，别把「在 main 上」当免检（另见 `crates/engine/tests/bot_projection.rs` 494 行）。
- `27e17541` 在分支 `origin/nia/NIA-75-fix-ticket-status-flapping`（17:57），还没并入 `origin/main`（`12afdf2f`，17:47）；把它当已发布之前要确认。
- 数字的复核基于 `bots.sqlite3` 的 21:12 快照；之后有新事件要重算。
