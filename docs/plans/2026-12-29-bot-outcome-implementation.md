# Nia Bot 结果驱动方案：实施记录

本文对应 `2026-12-29-bot-outcome-driven-design.md` 的 M0–M8，记录可运行的边界，
不把设计目标当成已经证明的线上指标。旧工单接口继续可用；只有显式创建为
`verified-pull-request` 的新工单进入新路径，不再让两种调度器写同一张工单。

## 从请求到交付

1. **接收和拆项（M1）**：`crates/bot/src/intake.rs` 先按可信消息标识写入
   `bot_requests`，同一来源重投返回原请求。`bot_request_items` 的 `item_id`
   在首次规划事务里生成，重试按 ID 读回，不按改过措辞的标题猜。没有已接收
   记录、引用原文不匹配、项目越界或授权版本已变化，都不能物化新工单；物化
   和 `ticket_id` 关联在同一 SQLite 事务。桌面、飞书与两套 Bot 工具共享此入口。
   `bot/engine intake` 只接受本轮已登记的原话，不把 worker 输出、转述或通知
   当作用户授权。
2. **目标与证据（M2）**：`Ticket.goal_revision` 把「用户要的结果」标成版次，
   `control_revision` 把暂停、取消、重开与纠正也纳入代际。改验收只能走
   `AmendGoal`，它会同时抬版次、清掉旧结果；旧快照不能结单。`TicketView.outcome`
   是可选展示扩展，不是执行依据；旧字段保留兼容。`verified-pull-request`
   完成必须由独立核验产生 `verified-delivery` 证据，worker 自己报绿不算。
3. **观察与调度（M3）**：`source_control` 的 `DeliveryReading` 同时带
   repository/PR 身份、head/base 与新鲜度，旧提交的检查与当前提交的检查
   分开；`change_requests` 事件只唤醒「需要重查」，不把文案直接变成动作。
   同目标合并探针，失败有界退避，网络失败保留上次值并标 `unknown`。没有
   GitHub webhook 服务，不把「没有事件」当健康。
4. **可恢复动作（M4）**：`bot_outcome_actions` 固定 `attempt_key → 消息 ID`
   （`bot-delivery-action-{attempt_key}`），认领、发送和结果三个边界都有持久
   状态。同一目标/版次的修复尝试有总预算，跨重启和重投不重置；发送结果不明
   先查原会话固定消息，不盲重发。`Pause` 阻止新动作，`Resume` 只在无活跃
   执行时允许，`Cancel` 写控制意图并尽力中断，`Reopen`/`AmendGoal` 是新代际。
   控制接口是本地用户专属，agent token 不能给自己授权。
5. **自动杂务与研判（M5）**：`follow_up.rs` 是纯函数策略，输入目标、当前
   证据。普通冲突在 Bot 的「允许自动合并 PR」开关与预算内由原 worker、原
   工作树续作；CI 红灯只回报给用户等待决策（NIA-102 起不再自动修复）；没有
   provider 条件写能力的重跑、发布保持关闭。开关开启时，可合并且 CI 通过的
   PR 先经无工具模型 `merge_risk` 审阅风险，无风险才 `gh pr merge --merge`
   自动合并，有风险写成待决，不占前台回复。
6. **通知与界面（M6）**：已验证结果和真实决策经 `bot_verified_notices` 持久化，
   以目标/版次/待决身份去重，投递前复核网关状态；只追加主会话展示，不唤醒
   主会话模型。看板与详情显示结果类型、下一步、证据来源与新鲜度。渠道故障
   按 binding 收口成一条本地健康状态，不重复刷屏。旧客户端缺字段时退回旧
   展示，不把展示值写回控制面。
7. **权限与纠正（M7）**：自动合并只由 Bot 上本地用户设置的布尔开关
   `BotPolicy.autoMergePr` 控制（NIA-102 起替代按项目绑定的
   `bot_outcome_grants` / `SetOutcomeGrant` / `repair-checks` /
   `repair-blockers`，旧表与 RPC 已删除，避免把旧授权静默迁移成自动合并）。
   检查通过、记忆和 SOUL 规则都不能授权推送、合并；旧版把每次已通过检查
   写入 MEMORY 的自动行为已删除，并经整理任务清理历史噪音。
8. **迁入与回滚（M8）**：新工单只由显式 `completionPolicy` 进入，旧工单
   不改不改写。关闭 Bot 的「允许自动合并 PR」是止血开关，阻止后续自动动作
   但保留只读核验和未决问题。`goal_revision` / `control_revision` 使旧快照
   和旧命令自然失效；回滚不能删事实表。

## 停止条件与不在本批的能力

- 不做自动发布、跨仓改代码、自动重开 PR 或强推，也不允许修改目标分支；自动合并只在开关开启且 LLM 判无风险时执行（NIA-102）。
- 缺少 provider 侧条件写（例如 GitHub Actions 重跑没有 compare-and-set）时，
  只报告阻塞，不冒险发第二次。
- 多 PR 目标、GitLab 等第二 provider、模型研判的自动提交和线上影子对照没有
  放行。它们的验证靠同一 `DeliveryReading` / 策略接口接入，不另起状态机。
- 自动续作与自动合并必须由本地用户在 Bot 设置里显式打开开关；不存在「对某个空间一般信任」或者从对话里
  读来的权限。生产回放、P95 首响需要真实采样；这里的验收是控制时钟、Mock
  worker 与假 GitHub 证据的确定性用例，不是线上 SLA 或效果数字。

## 自动验收入口

每条红线在相邻的 Rust 单测/集成测试里：重复投递同 ID；拆项重试稳定；旧
head、旧证据、暂停/取消后的迟到结果不能结单；同一冲突/检查故障只发一次；
发送后崩溃不重发；未知不当作成功；授权过期/改仓失效；通知不启动模型；
不把通过检查写成长期记忆。桌面 Luau 的验证用其自身轻量用例，不跑全量。

详细验证输出与未跑项见最终交接；不要把 `cargo check` 通过写成行为已证明。

## 本次已知未接线（不要把策略单测当功能已上线）

- `follow_up::TriageBudget` 和 `TriageTool` 只是纯策略单测：没有模型 runner。
  `FollowUpDecision::Triage(_)` 在 `verified.rs` 里按 `NeedDecision` 落成待决
  waiting，不自动调用只读取证。
- 没有 provider 条件重跑能力：`InfrastructureFailure` 有 checks 授权时决策层
  会给出 `RerunChecks`，`verified.rs` 只写「未自动重跑」的阻塞，不调用远端。
- 发送后崩溃的 outcome action 在重启时被 `recover_leases` 结束为 lost，phase
  变成 `outcome-unknown`：占用预算、不再自动发；`DocHost::outcome_wake_recorded`
  只有查询 helper，尚未接入自动确认。
- 桌面 intake 的「已接收但还没 handed_off」没有重启恢复（`pending_channel_requests`
  只扫 Feishu channel=1）；remote/paired desktop 不走 intake；飞书附件只存 id，
  不做本地文件校验；pending 重试仍按当前 topic 态重算目标。
- 验收全部是 Mock worker / 假 GitHub 证据；不证明线上 P95 或自主完成率。
