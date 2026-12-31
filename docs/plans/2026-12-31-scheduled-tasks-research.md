# 定时任务调研与落地（NIA-94）

日期：2026-12-31。看了 Orca、T3 Code、Mika（用户说的 mica）三家的定时任务实现，定下 Nia 这一期的做法。

## 三家怎么做的

### Orca（本机 `/Applications/Orca.app` 1.4.304，文档 `orca skills get orca-cli --reference automations`）

- **概念**：automation = 触发条件 + 一段 prompt + 选 provider + 每次运行落到哪。
- **触发**：hourly / daily / weekdays / weekly / 5 段 cron / RRULE，`--once --by` 一次性；还能带一条 `precheck` 命令，失败就记 `skipped_precheck` 跳过本次；`run now` 绕过 precheck。
- **落点**：每次运行可以新开 worktree、用已有 workspace、复用会话、或交给 Bot；Bot 自动化还有 `--runs-in new|chat|chat:<id>` 和 `--results-to`。
- **历史**：有 run 列表和 cancel-run。
- **存储**：Orca 本地（去中心化单机 app），未深挖 asar。

### T3 Code（`/Volumes/Data2/workspace/t3code`，`apps/server/src/scheduledTasks/ScheduledTaskService.ts` 2800+ 行）

- **触发**：`once` / `interval`（`everyMs`，有最小间隔）/ `fixed_time`（`timeOfDay` + `weekdays`）/ `webhook` 四类；通用 `Scheduler.ts` 每 5 秒 tick 一次注册式调度。
- **补跑**：`isMissedFixedTimeRun` 给 10 分钟宽限，错过的固定时刻会补跑；`currentFixedTimeSlot` 做槽位去重。
- **落点**：新 thread 每次 / 固定 thread 持续对话 / 固定 thread 每次新 session 三选一。
- **操作**：run now、pause/resume、enable、rotate webhook token、列 webhook deliveries。
- **webhook**：模板占位符、签名、过滤、去重、合并、离线缓冲——体量很大，单机桌面用不上。

### Mika（`/Volumes/Data2/workspace/Mika`，Kotlin/Android，`core/.../core/trigger/Triggers.kt` 等）

- **模型**：agent 工具 `schedule_task`（create/list/edit/pause/resume/delete/run_now/reschedule）；Plan/Trigger + TriggerWindow 状态机（Claimed/Dispatched/ActionDispatched/Delivered/Skipped/Failed/Unknown），`slotTaken` 防同槽位重复触发。
- **触发**：每日本地钟点 + weekdays + IANA 时区、`intervalMinutes`、一次性 `at`；还有 condition/notifyWhen/cooldown、`whenIdle`、执行窗口（deepseek_off_peak/custom）、失败连击阈值。
- **提醒类**：固定文本直接发通知，不走模型。

## 对比与取舍

| 维度 | Orca | T3 Code | Mika | Nia 这一期 |
| --- | --- | --- | --- | --- |
| 调度表达 | cron/RRULE/预设 | once/interval/fixed_time/webhook | 钟点/星期/间隔/一次性 | **间隔**（分钟/小时）与**每日时间 + 星期**，不引入 cron 解析 |
| 存储 | 本地 | 服务端 SQL | Room | `bots.sqlite3` 新增 `scheduled_tasks` + `scheduled_task_runs` |
| 一次运行落到哪 | worktree/已有 workspace/会话/Bot | 新 thread / 持续 thread / 新 session | 会话 | **每次运行独立新会话**（不复用主会话，避免把自动内容伪装成用户消息混进对话） |
| 项目绑定 | workspace/worktree | thread | 无项目概念 | 绑 Nia Space（spaceId + path 作 cwd），不绑则用共享临时目录 |
| 内容 | prompt + precheck | prompt | reminder 固定文本 / 模型动作 | 一段 LLM 自然语言；每次带固定头说明这是定时触发、无人值守 |
| 历史与状态 | run 历史、取消 | run 历史、取消 | TriggerWindow 状态机 | `scheduled_task_runs`（running/ok/failed/cancelled，summary/error、chatId、trigger、耗时），可打开对应会话、运行中可取消 |
| 失败 | precheck 跳过 | 记录 | failureStreak | 启动失败也记一条 failed run；watcher 在引擎重启后按 running run 重挂 |

没做的：cron/RRULE、一次性任务、webhook、补跑宽限（错过就下次 tick 再触发，after the fact `advance` 从当前时间重算）、每任务时区（按引擎所在机器本地时间）、按任务选 harness/模型（走引擎默认 harness）。

## Nia 落地

- **协议**（`crates/proto/src/bot.rs`）：`ScheduleSpec`（`interval` / `daily`）、`ScheduledTask`、`ScheduledTaskRun`、`ScheduledRunStatus`；`ScheduleSpec::next_after` 在本地墙钟上找下一次。
- **存储**（`crates/bot/src/store/scheduled.rs`）：两张表，`scheduled_tasks` 与 `scheduled_task_runs`（外键级联删）；联查最新一次运行状态/摘要和运行次数；`due_scheduled_tasks` 只挑启用、到点且没有在跑的运行的任务。
- **调度与执行**（`crates/engine/src/bot/scheduled.rs`）：supervisor 30 秒 tick 调用 `scheduled::tick`，先把 `next_run_at` 往后推再启动运行（启动失败也不会原地空转）；运行沿用后台任务 `bot/tasks.rs` 的骨架：建独立 chat（绑定项目时 space_id + 项目路径作 cwd）→ 订阅会话 → 落 running run → 改名「定时任务 · {name}」→ 通过 `doc_host.queue_scheduled_task` 排队 prompt（消息 id 前缀 `bot-scheduled-`，注册为 internal，不授权工单派发，所以不会以用户消息混进任何 Bot 会话）→ watcher 等这一轮结束写结果并通知。手动「立即运行」不改下一次计划时间。引擎重启时 `restore_watchers` 重挂，宽限期过后仍未结束记失败。
- **RPC**（`crates/rpc`、`crates/engine/src/rpc.rs`）：`WatchScheduledTasks`（列表推送）、`List/Get/Create/Update/Delete/SetScheduledTaskEnabled/RunScheduledTask/ListScheduledTaskRuns/CancelScheduledTaskRun`。
- **桌面端 host**（`apps/zgx/src/bots.rs`）：转发以上方法，并把 `scheduled_tasks` 作为 shared 给界面。
- **界面**（`apps/zgx/ui/screens/scheduled`，`apps/zgx/ui/account/scheduled.luau`）：左侧面板新增「定时任务」入口（`/scheduled` 路由，在聊天页位置显示，Esc 返回）；页面左列是任务列表（名称、启用/暂停徽标、计划摘要 + 项目 + 下次运行、执行内容摘录、最近一次结果，操作为暂停/启用、立即运行、历史、编辑、删除），右列是选中任务的运行历史（执行内容全文、每次运行的状态/触发方式/耗时/摘要或错误、打开会话、运行中可取消）；新建/编辑是对话框表单：名称、绑定项目下拉（来自 `sessions.projects`，含「不绑定项目」）、计划（间隔 数值+单位 或 每天 HH:MM + 星期多选）、执行内容多行输入；删除有确认框；保存/删除/启动有 toast 反馈。
