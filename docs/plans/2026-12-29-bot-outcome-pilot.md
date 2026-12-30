# Nia Bot：GitHub PR 交付试点

这是「以交付结果为中心」方案的 P1 实施记录，不是旧工单系统的全量迁移。

## 怎么用

- 用户明确要求「修复并交付一个 CI 通过的 GitHub PR，不用合并」时，Bot 开单选 `verified-pull-request`。需要独立工作树和明确验收条件；旧工单和默认策略不变。
- 只核验 `github.com` 同仓 PR。引擎设备需要可用的 `gh` 登录。PR 必须属于原 worker 分支、指向约定目标分支，有实际改动、不是草稿、没有冲突，且当前 **head** 的 CI 汇总通过并至少有一个成功检查。通过只意味着 PR 交付，不意味着符合分支保护、已合并或已发布。
- 自动冲突续作默认关闭。本机用户通过 `SetOutcomeGrant` 为某个项目设置
  `repair-conflicts` / `repair-checks` / `repair-blockers`、精确 repository 与
  base branch、未来到期时间后，才允许该项目的核验型任务在原会话、原工作树
  续作并正常推送。改绑定、改 base/checkout 或设回 `observe` 会立刻失效并留
  审计（`bot_outcome_grant_audit`）。原先的 `NIA_BOT_CONFLICT_PILOT_SPACE`
  环境变量已删除，不再读取。也可以 `Pause` 单个目标或取消任务，阻止后续
  自动动作。

## 改了什么

| 落点 | 目的和可观察效果 |
| --- | --- |
| `crates/engine/src/bot/native.rs`、`crates/frontdesk/src/tools.rs`、`crates/mcp/src/tools.rs` | 两套前台都可选按证据验收的目标，沿用现有原话校验、持久开单与回执；不在前台同步查 GitHub。 |
| `crates/engine/src/source_control.rs`、`crates/engine/src/bot/verified.rs` | 独立查询绑定的 PR，核对仓库、来源/目标分支、head/base 和 CI 的提交身份。worker 说「绿了」、旧提交绿灯或查询失败都不能结单。前台查状态不阻塞于该请求。 |
| `crates/bot/src/store.rs`、`crates/bot/src/store/outcome.rs`、`crates/engine/src/bot/supervisor.rs` | 自动续作持久认领（`bot_outcome_actions`）；同一 head/base 不重发，同一目标版本最多两次。授权/控制版本变化使旧动作失效。原 worker 正忙或输入待处理不抢占。已认领又失去确认的动作保守视为未知；不盲重发或新开 worker。 |
| `crates/engine/src/sessions.rs`、`crates/engine/src/rpc.rs` | 停 worker 即持久暂停；取消先写控制意图，阻止旧证据结单和未发动作，尽力中断已经发送的动作。已到远端的改动无法承诺撤销。 |
| `crates/bot/src/projection.rs`、`crates/engine/src/doc_host.rs` | 正常等检查不进人工 Inbox；确认阻塞或交付时持久记待发通知，桌面主会话只追加一条简报，不为它启动模型。结单事件能追溯 GitHub head/base 和核验时间。 |

## 本次边界

- CI 红灯（`repair-checks` 授权内）会把可复现的代码失败交回原 worker；缺失/环境性失败只报阻塞。关闭/重定向 PR、草稿、未知状态不会触发改代码或合并。试点用有界后台查询和失联退避，还未接入独立 GitHub webhook。
- 自动续作是对现有 worker 的授权，不是新沙箱。只为可信隔离项目启用；禁止强推与合并写在续作指令中，仍应配置仓库侧保护和 worker 权限。
- 本批已补独立入站回执与多诉求规划账本（M1）、结果通知与新鲜度视图（M6）、授权与纠错（M7）；仍不做未知故障的模型研判提交、自动合并/发布或回放评测平台。现有能力不改默认。也不应把旧引擎直接接管仍含新版工单的账本当作回滚。
- 本地验收用模拟 GitHub 证据和 Mock worker，不读写线上 PR；生产首响 P95 和真实项目上的自主完成率还需试点采样。

## 本地验收

- 引擎定向用例（`bot::` 113 项、`source_control::` 65 项、`change_requests::` 17 项、`follow_up::` 7 项）通过：覆盖原 worker 续作、当前提交核验、人工停止及取消、不唤醒主会话、旧 reconcile / watcher 回归，以及 GitHub 读请求的仓库绑定。
- `nia-bot` 152 项通过（含 intake/outcome/notices 的新用例）。
- `bot_projection` 的心跳用例通过；`worker_review_stop_retry_and_manual_status_rules` 超时。基线测试的 Mock 匹配 `工单：` / `[工单续作]`，而基线实际提示用 `Issue：` / `[Issue 续作]`，测试因此没等到被控制的 worker。未修改该用例。
